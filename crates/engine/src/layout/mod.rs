//! Layout: turns a styled document into a tree of positioned fragments.
//!
//! The box tree is temporary. Only the fragment tree survives, which is
//! immutable and reference counted, so tabs of equal width can share it.

mod anchor;
mod block;
mod boxes;
pub mod changes;
mod columns;
mod controls;
pub mod depth;
pub mod field;
mod flex;
mod float;
mod grid;
mod inline;
mod math;
mod operators;
pub mod restyle;
pub mod snap;
mod table;
pub mod views;

use crate::css::background::Layers;
use crate::css::color::{self, Color};
use crate::css::effects;
use crate::css::property::Display;
use crate::css::property::{Align, Blend, BorderStyle, Clear, Float, ListStyle, Overflow, Pointer, Position, Size};
use crate::css::selector::Pseudo;
use crate::css::shape::Around;
use crate::css::sheet::Viewport;
use crate::css::values::Lp;
use crate::css::words::Word as Rule;
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::image::ImageData;
use crate::state::State;
use crate::style::{ComputedStyle, StyleTree};
use crate::svg::Vectors;
use crate::text::{FontSet, Shaped, TextBackend};
use boxes::{BoxKind, BoxNode, Item, Way};
use field::Lines;
use float::Floats;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;

/// Everything a page has loaded besides its styles.
#[derive(Clone, Default)]
pub struct Resources<'a> {
    /// By the address as it is written in the page or in the style.
    pub images: Arc<HashMap<Arc<str>, Arc<ImageData>>>,
    pub fonts: Option<Arc<FontSet>>,
    pub vectors: Option<&'a Vectors>,
    /// Icon collections used by `<use href="file.svg#icon">`.
    pub sprites: Arc<HashMap<Arc<str>, Arc<Document>>>,
    pub state: Arc<State>,
}

#[derive(Clone, Debug)]
pub struct Child {
    pub x: f32,
    pub y: f32,
    pub frag: Arc<Fragment>,
}

/// A positioned box. Coordinates are relative to the parent's border box.
#[derive(Clone, Debug)]
pub struct Fragment {
    /// How opaque the boxes are together that it belongs to but does not lie in.
    pub fade: f32,
    /// The place in the order of the outermost box around that has one, if it
    /// does not lie in that.
    pub over: Option<i32>,
    pub node: NodeId,
    pub style: Arc<ComputedStyle>,
    pub w: f32,
    pub h: f32,
    pub kind: FragmentKind,
    pub children: Vec<Child>,
    /// Extent of everything painted, for culling: left, top, right, bottom.
    pub ink: [f32; 4],
    /// Right and bottom end of the contents, for scrolling.
    pub content: (f32, f32),
    /// Bottom end of what lies in the usual order, with its margin and the
    /// padding below.
    pub flow: f32,
    /// Something in it changes what lies below, and needs all of that for it.
    pub glass: bool,
    /// Something in it looks different wherever the page is scrolled to.
    pub still: bool,
    /// Colours of something in it are mixed with what lies below that, but not
    /// with what is below the box.
    pub mixes: bool,
    /// Something inside may stay where it is while the page scrolls.
    pub sticks: bool,
    /// Scrolling comes to rest at certain places in here.
    snaps: bool,
    /// Boxes elsewhere have got its opacity.
    pub leaks: bool,
    pub depth: Option<Arc<depth::Depth>>,
    /// How far the frame lies below the top, and the part of the line there that
    /// is left out for a title.
    pub gap: Option<Box<[f32; 3]>>,
    /// It only covers what is below, and is no part of the element.
    pub covers: bool,
    /// It will be painted many times and stay the same.
    pub lasts: bool,
}

/// Scroll offsets of boxes inside the page.
///
/// How far the page itself has moved sideways is kept with `Document::ROOT`.
pub type Scrolls = HashMap<NodeId, (f32, f32)>;

/// Left end of the page in the visible area.
pub fn left_of(scrolls: &Scrolls) -> f32 {
    scrolls.get(&Document::ROOT).map_or(0.0, |s| -s.0)
}

/// Behind the text that is selected in a field.
const SELECTED: Color = Color(0xFFA8_CDF5);

/// What is under a point of the page.
#[derive(Debug, Default)]
pub struct Hit {
    pub node: Option<NodeId>,
    pub pointer: Pointer,
    /// Scrollable boxes from the inside out, with their scroll range.
    pub scrollers: Vec<(NodeId, (f32, f32))>,
    /// The frame there, and the place in the page that it shows.
    pub frame: Option<(Arc<crate::frame::Surface>, (f32, f32))>,
}

#[derive(Clone, Debug)]
pub enum FragmentKind {
    /// Paints background and borders.
    Box,
    /// Generated wrapper that paints nothing itself.
    Anonymous,
    Text {
        words: Box<[(f32, Arc<Shaped>)]>,
        baseline: f32,
    },
    /// Image in the given content rectangle (x, y, w, h).
    Image(Arc<ImageData>, [f32; 4]),
}

impl Fragment {
    fn new(
        node: NodeId,
        style: &Arc<ComputedStyle>,
        w: f32,
        h: f32,
        kind: FragmentKind,
        mut children: Vec<Child>,
    ) -> Self {
        if matches!(kind, FragmentKind::Box) {
            depth::place(&mut children, style, w, h);
        }
        Fragment::flat(node, style, w, h, kind, children)
    }

    fn flat(
        node: NodeId,
        style: &Arc<ComputedStyle>,
        w: f32,
        h: f32,
        kind: FragmentKind,
        mut children: Vec<Child>,
    ) -> Self {
        if matches!(kind, FragmentKind::Box) {
            children.iter_mut().for_each(|c| follow(c, style, (w, h)));
        }
        let glow = style.glow();
        let mut ink = [-glow, -glow, w + glow, h + glow];
        let mut content = (w, h);
        let is_text = matches!(kind, FragmentKind::Text { .. });
        let mut sticks = false;
        let mut snaps = !is_text && style.rare.as_ref().is_some_and(|r| r.snap.is_some());
        let mut glass = style.backdrop.is_some() && !is_text;
        let fixed = |l: &Arc<Layers>| (0..l.images.len()).any(|i| l.is_fixed(i));
        let mut still = style.layers.as_ref().is_some_and(fixed) && !is_text;
        let mut mixes = false;
        for c in &children {
            let f = &*c.frag;
            mixes |= f.is_box() && f.style.blend != Blend::Normal || f.mixes && !crate::paint::is_context(f);
            glass |= c.frag.glass;
            snaps |= c.frag.snaps;
            still |= c.frag.still;
            sticks |= c.frag.sticks || c.frag.style.position == Position::Sticky && c.frag.is_box();
            let i = c.frag.outer_ink();
            if !style.clip || is_text {
                ink = [ink[0].min(c.x + i[0]), ink[1].min(c.y + i[1]), ink[2].max(c.x + i[2]), ink[3].max(c.y + i[3])];
            }
            let end = c.frag.end();
            content = (content.0.max(c.x + end.0), content.1.max(c.y + end.1));
        }
        // Nothing gets out of a mask.
        if style.mask.as_ref().is_some_and(|m| m.has_image()) && !is_text {
            ink = [0.0, 0.0, w, h];
        }
        Fragment {
            fade: 1.0,
            over: None,
            node,
            style: style.clone(),
            w,
            h,
            kind,
            children,
            ink,
            content,
            flow: 0.0,
            glass,
            still,
            mixes,
            sticks,
            snaps,
            leaks: false,
            depth: None,
            gap: None,
            covers: false,
            lasts: false,
        }
    }

    /// The same box with something else in it.
    fn with_children(&self, children: Vec<Child>) -> Fragment {
        let (fade, over, leaks, flow, depth) = (self.fade, self.over, self.leaks, self.flow, self.depth.clone());
        let gap = self.gap.clone();
        let new = Fragment::flat(self.node, &self.style, self.w, self.h, self.kind.clone(), children);
        Fragment { fade, over, leaks, flow, depth, gap, ..new }
    }

    /// Text and anonymous boxes borrow the style of the element around them,
    /// so effects must not be applied to them again.
    pub fn is_box(&self) -> bool {
        matches!(self.kind, FragmentKind::Box | FragmentKind::Image(..))
    }

    /// The painted extent after this box's own transform.
    pub fn outer_ink(&self) -> [f32; 4] {
        let i = self.ink;
        let Some(m) = self.matrix().filter(|_| self.is_box()) else { return i };
        let c = [(i[0], i[1]), (i[2], i[1]), (i[0], i[3]), (i[2], i[3])].map(|(x, y)| effects::map(m, x, y));
        let fold = |f: fn(f32, f32) -> f32, v: [f32; 4]| v.into_iter().reduce(f).unwrap_or(0.0);
        let (xs, ys) = (c.map(|p| p.0), c.map(|p| p.1));
        [fold(f32::min, xs), fold(f32::min, ys), fold(f32::max, xs), fold(f32::max, ys)]
    }

    /// Right and bottom end as seen from the parent.
    fn end(&self) -> (f32, f32) {
        // Transformed boxes are scrolled to where they appear.
        match self.matrix().filter(|_| self.is_box()) {
            Some(_) => {
                let i = self.outer_ink();
                (i[2], i[3])
            }
            None if self.style.clip => (self.w, self.h),
            None => self.content,
        }
    }

    pub fn scroll_range(&self) -> (f32, f32) {
        let b = self.style.borders();
        let (mut x, mut y) = (0.0f32, self.flow);
        for c in &self.children {
            let e = c.frag.end();
            (x, y) = (x.max(c.x + e.0), y.max(c.y + e.1));
        }
        let room = (self.w - b[1], self.h - b[2]);
        ((x - room.0).max(0.0), (y - room.1).max(0.0))
    }

    /// How far the user can scroll the contents.
    pub fn user_range(&self) -> (f32, f32) {
        let (x, y) = self.scroll_range();
        let locked = self.style.used_overflow().map(|o| matches!(o, Overflow::Hidden | Overflow::Clip));
        (if locked[0] { 0.0 } else { x }, if locked[1] { 0.0 } else { y })
    }

    /// Where child `c` appears when this box is at `(x, y)`: scrolling and
    /// `position: sticky` included. `k` is the scale of all coordinates and
    /// `port` the vertical range of the surrounding scroll area.
    pub fn place(&self, c: &Child, (x, y): (f32, f32), k: f32, port: (f32, f32), scrolls: &Scrolls) -> (f32, f32) {
        let (sx, sy) = if self.style.moves && self.is_box() {
            scrolls.get(&self.node).copied().unwrap_or_default()
        } else {
            (0.0, 0.0)
        };
        let cx = x + (c.x - sx) * k;
        let mut cy = y + (c.y - sy) * k;
        let s = &c.frag.style;
        if s.position == Position::Sticky && c.frag.is_box() {
            // It never leaves its parent.
            if let Some(top) = s.inset[0].resolve(None) {
                let lowest = y + (self.h.max(self.content.1) - sy - c.frag.h) * k;
                cy = cy.max((port.0 + top * k).min(lowest));
            }
            if let Some(bottom) = s.inset[2].resolve(None) {
                cy = cy.min((port.1 - (bottom + c.frag.h) * k).max(y));
            }
        }
        (cx, cy)
    }

    fn memory(&self) -> usize {
        let own = match &self.kind {
            FragmentKind::Text { words, .. } => words.len() * size_of::<(f32, Arc<Shaped>)>(),
            _ => 0,
        };
        size_of::<Self>()
            + own
            + self.children.capacity() * size_of::<Child>()
            + self.children.iter().map(|c| c.frag.memory()).sum::<usize>()
    }
}

/// Finds the line that a box moves along, if that lies in the box around it.
fn follow(c: &mut Child, around: &ComputedStyle, (w, h): (f32, f32)) {
    let Some(t) = c.frag.style.transform.as_deref().filter(|_| c.frag.is_box()) else { return };
    let Some(area) = t.follows() else { return };
    let (from, size) = area_of(area, around, w, h);
    let Some(t) = t.settled(size, (from.0 - c.x, from.1 - c.y)) else { return };
    let mut s = ComputedStyle::clone(&c.frag.style);
    s.transform = Some(Arc::new(t));
    let f = &c.frag;
    let made = Fragment::flat(f.node, &Arc::new(s), f.w, f.h, f.kind.clone(), f.children.clone());
    let (depth, gap) = (f.depth.clone(), f.gap.clone());
    let same = (f.fade, f.over, f.leaks, f.flow, f.covers);
    c.frag = Arc::new(Fragment {
        fade: same.0,
        over: same.1,
        leaks: same.2,
        flow: same.3,
        covers: same.4,
        depth,
        gap,
        ..made
    });
}

/// A finished layout for one viewport.
#[derive(Debug)]
pub struct Layout {
    pub viewport: Viewport,
    pub root: Arc<Fragment>,
    /// `position: fixed` boxes, relative to the viewport.
    pub fixed: Vec<Child>,
    pub width: f32,
    pub height: f32,
    /// How far the page can move sideways.
    pub room: f32,
    /// Only scripts may scroll the page up and down.
    pub locked: bool,
    /// Background of the whole canvas.
    pub background: Color,
    /// Behind the text that the user marks, if the page has a wish.
    pub selection: Option<Color>,
    /// The element whose background went to the canvas.
    pub canvas: Option<(NodeId, Arc<ComputedStyle>)>,
    pub images: Arc<HashMap<Arc<str>, Arc<ImageData>>>,
    /// Text that scripts have marked.
    pub lit: Option<Arc<crate::select::Lit>>,
    /// Keeps the fonts of the shaped text loaded.
    pub fonts: Option<Arc<FontSet>>,
    /// Boxes that lie elsewhere when something is scrolled.
    pub follows: Vec<NodeId>,
    /// Scrolling comes to rest at certain places somewhere.
    pub snaps: bool,
    /// The mouse only finds this one.
    pub veil: Option<NodeId>,
    /// Where those boxes come in the page that belong to it as a whole.
    order: Arc<Order>,
}

/// Which boxes come first in the page, as far as that decides who is on top.
#[derive(Debug, Default)]
struct Order {
    /// By node.
    nodes: Vec<u32>,
    /// Of all boxes directly in the page but the first.
    over: Vec<u32>,
    fixed: Vec<u32>,
}

impl Order {
    fn new(doc: &Document, styles: &StyleTree, over: &[Child], fixed: &[Child]) -> Order {
        if over.is_empty() && fixed.is_empty() {
            return Order::default();
        }
        let mut nodes = vec![0; doc.len()];
        let mut n = 0;
        let is_leaf = |id| doc.first_child(id).is_none() && !doc.has_shadows();
        let mut open = vec![styles.flat.children(doc, Document::ROOT)];
        while let Some(top) = open.last_mut() {
            let Some(id) = top.next() else {
                open.pop();
                continue;
            };
            n += 1;
            nodes[id.0 as usize] = n;
            if !is_leaf(id) {
                open.push(styles.flat.children(doc, id));
            }
        }
        let place = |c: &Child| {
            let mut id = c.frag.node;
            // What is generated at the end comes after all the rest.
            if styles.pseudo(id, Pseudo::After).is_some_and(|s| Arc::ptr_eq(s, &c.frag.style)) {
                while let Some(last) = styles.flat.children(doc, id).last() {
                    id = last;
                }
            }
            nodes.get(id.0 as usize).copied().unwrap_or(u32::MAX)
        };
        let [over, fixed] = [over, fixed].map(|l| l.iter().map(place).collect());
        Order { nodes, over, fixed }
    }
}

impl Layout {
    /// Puts some raised boxes, sorted by `z-index` and with their places in the
    /// page, among others that are sorted, too.
    pub fn weave<T>(&self, all: &mut Vec<T>, some: Vec<(u32, T)>, key: impl Fn(&T) -> (i32, NodeId)) {
        let mut from = 0;
        for (place, t) in some {
            let z = key(&t).0;
            let is_before = |o: &T| {
                let (oz, node) = key(o);
                oz < z || oz == z && self.order.nodes.get(node.0 as usize).is_none_or(|n| *n <= place)
            };
            from += all[from..].iter().position(|o| !is_before(o)).unwrap_or(all.len() - from);
            all.insert(from, t);
            from += 1;
        }
    }

    /// The boxes directly in the page but the first, with their places in it.
    pub fn over(&self) -> impl Iterator<Item = (&Child, u32)> {
        self.root.children.iter().skip(1).zip(self.order.over.iter().copied())
    }

    pub fn memory(&self) -> usize {
        self.root.memory() + self.fixed.iter().map(|c| c.frag.memory()).sum::<usize>()
    }

    /// The boxes that stay where they are, from the lowest to the highest. Those
    /// in the same place lie as `fixed` has them.
    pub fn fixed_in_order(&self) -> Vec<(&Child, u32)> {
        let mut all: Vec<_> = self.fixed.iter().zip(self.order.fixed.iter().copied()).collect();
        all.sort_by_key(|(c, _)| c.frag.over.unwrap_or(c.frag.z()));
        all
    }

    /// What is at a position of the visible area.
    pub fn hit(&self, x: f32, y: f32, scroll: f32, scrolls: &Scrolls) -> Hit {
        let mut h = Hit::default();
        if self.veil.is_some() {
            return Hit { node: self.veil, ..h };
        }
        let port = (0.0, self.viewport.height);
        let fixed = self
            .fixed_in_order()
            .into_iter()
            .map(|(c, place)| {
                let Child { x, y, frag } = c;
                let z = frag.over.unwrap_or(frag.z());
                (place, Over { z, frag, at: (*x, *y), port, flat: false, scrollers: Vec::new() })
            })
            .collect();
        let (at, p) = ((left_of(scrolls), -scroll), (x, y));
        let mut over = Vec::new();
        let key = |o: &Over| (o.z, o.frag.node);
        let clip = Clipped { p, port, scrolls, clipped: false };
        if let Some(first) = self.root.children.first() {
            collect_child(&self.root, first, at, clip, &mut Vec::new(), &mut over);
        }
        over.sort_by_key(|o| o.z);
        for (c, place) in self.over() {
            let mut own = Vec::new();
            collect_child(&self.root, c, at, clip, &mut Vec::new(), &mut own);
            own.sort_by_key(|o| o.z);
            self.weave(&mut over, own.into_iter().map(|o| (place, o)).collect(), key);
        }
        self.weave(&mut over, fixed, key);
        hit_sorted(&self.root, at, p, port, scrolls, over, &mut h);
        h
    }

    /// Where everything is in the visible area, by node. Texts and pieces of
    /// broken lines are joined.
    pub fn boxes(&self, scroll: f32, scrolls: &Scrolls) -> Areas {
        let mut out = Areas::default();
        let port = (0.0, self.viewport.height);
        let flat = effects::shift(0.0, 0.0);
        measure(&self.root, (left_of(scrolls), -scroll), flat, port, scrolls, None, None, &mut out);
        for c in &self.fixed {
            measure(&c.frag, (c.x, c.y), flat, port, scrolls, None, None, &mut out);
        }
        out
    }

    /// The same for a few nodes, given with all above them. That is much less
    /// work.
    pub fn boxes_of(&self, nodes: &[NodeId], above: &[NodeId], scroll: f32, scrolls: &Scrolls) -> Areas {
        let mut out = Areas::default();
        let port = (0.0, self.viewport.height);
        let flat = effects::shift(0.0, 0.0);
        measure(&self.root, (left_of(scrolls), -scroll), flat, port, scrolls, Some((nodes, above)), None, &mut out);
        for c in &self.fixed {
            measure(&c.frag, (c.x, c.y), flat, port, scrolls, Some((nodes, above)), None, &mut out);
        }
        out
    }

    /// Top of the box generated by `node`, for fragment navigation.
    pub fn offset_of(&self, node: NodeId, doc: &Document) -> Option<f32> {
        fn find(f: &Fragment, y: f32, node: NodeId, doc: &Document) -> Option<f32> {
            let own = doc.upwards(f.node).any(|n| n == node);
            if own && !matches!(f.kind, FragmentKind::Anonymous) {
                return Some(y);
            }
            f.children.iter().find_map(|c| find(&c.frag, y + c.y, node, doc))
        }
        find(&self.root, 0.0, node, doc)
    }
}

pub type Areas = crate::fast::HashMap<NodeId, Area>;

/// A measured box.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// Left, top, right and bottom as they appear.
    pub rect: [f32; 4],
    /// Size before any transformation.
    pub w: f32,
    pub h: f32,
    pub borders: [f32; 4],
    pub padding: [f32; 4],
    /// Size of what can be scrolled to.
    pub content: (f32, f32),
    /// Made by an element, not only by text in it.
    pub is_box: bool,
}

impl Area {
    /// How far the contents can be scrolled, by a script at least.
    pub fn scroll_room(&self) -> (f32, f32) {
        let b = &self.borders;
        let room = |content: f32, size: f32| (content - size).max(0.0);
        (room(self.content.0, self.w - b[1] - b[3]), room(self.content.1, self.h - b[0] - b[2]))
    }
}

#[allow(clippy::too_many_arguments)]
fn measure(
    f: &Fragment,
    at: (f32, f32),
    m: effects::Matrix,
    port: (f32, f32),
    scrolls: &Scrolls,
    only: Option<(&[NodeId], &[NodeId])>,
    around: Option<NodeId>,
    out: &mut Areas,
) {
    // What belongs to an element lies in the boxes of those above it.
    let is_asked = only.is_none_or(|o| o.0.contains(&f.node));
    if !is_asked && only.is_some_and(|o| !o.1.contains(&f.node)) {
        return;
    }
    let is_box = f.is_box();
    let m = match f.matrix().filter(|_| is_box) {
        // The matrix refers to the corner of the box.
        Some(own) => {
            let (to, back) = (effects::shift(at.0, at.1), effects::shift(-at.0, -at.1));
            effects::multiply(m, effects::multiply(to, effects::multiply(own, back)))
        }
        None => m,
    };
    if !matches!(f.kind, FragmentKind::Anonymous) && is_asked && !f.covers {
        let corners = [(at.0, at.1), (at.0 + f.w, at.1), (at.0, at.1 + f.h), (at.0 + f.w, at.1 + f.h)];
        let c = corners.map(|(x, y)| effects::map(m, x, y));
        let low = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min);
        let high = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max);
        let (xs, ys) = (c.map(|p| p.0), c.map(|p| p.1));
        let rect = [low(xs), low(ys), high(xs), high(ys)];
        match out.get_mut(&f.node) {
            // `::before` and the like count for the size of the box they are
            // in, but are no part of it.
            Some(a) if around == Some(f.node) || a.is_box && f.style.is_out_of_flow() => {}
            Some(a) => a.join(rect),
            None => {
                let borders = if is_box { f.style.borders() } else { [0.0; 4] };
                let range = if is_box { f.scroll_range() } else { (0.0, 0.0) };
                let inner = (f.w - borders[1] - borders[3], f.h - borders[0] - borders[2]);
                let area = Area {
                    rect,
                    w: f.w,
                    h: f.h,
                    borders,
                    padding: std::array::from_fn(|i| if is_box { f.style.padding[i].resolve(f.w) } else { 0.0 }),
                    content: (inner.0 + range.0, inner.1 + range.1),
                    is_box,
                };
                out.insert(f.node, area);
            }
        }
    }
    let port = if f.style.moves && is_box { (at.1, at.1 + f.h) } else { port };
    for c in &f.children {
        measure(
            &c.frag,
            f.place(c, at, 1.0, port, scrolls),
            m,
            port,
            scrolls,
            only,
            if is_box { Some(f.node) } else { around },
            out,
        );
    }
}

impl Area {
    /// Grows to cover another rectangle as well.
    pub fn join(&mut self, r: [f32; 4]) {
        let s = &mut self.rect;
        *s = [s[0].min(r[0]), s[1].min(r[1]), s[2].max(r[2]), s[3].max(r[3])];
        (self.w, self.h) = (s[2] - s[0], s[3] - s[1]);
    }
}

impl Layout {
    /// Left, top, width and height of an element from the corner of the box
    /// around it that is scrolled (or of the page), as if nothing was scrolled
    /// or transformed. `above` are the elements around it.
    pub fn plain_place(&self, id: NodeId, scroller: NodeId, above: &[NodeId]) -> Option<[f32; 4]> {
        fn find(f: &Fragment, at: (f32, f32), id: NodeId, scroller: NodeId, above: &[NodeId]) -> Option<[f32; 4]> {
            if f.node == id && f.is_box() {
                return Some([at.0, at.1, f.w, f.h]);
            }
            let is_way = matches!(f.kind, FragmentKind::Anonymous) || above.contains(&f.node);
            if !is_way {
                return None;
            }
            let b = f.style.borders();
            let at = if f.node == scroller && f.is_box() { (-b[3], -b[0]) } else { at };
            f.children.iter().find_map(|c| find(&c.frag, (at.0 + c.x, at.1 + c.y), id, scroller, above))
        }
        let fixed = self.fixed.iter().map(|c| (&c.frag, (c.x, c.y)));
        let all = std::iter::once((&self.root, (0.0, 0.0))).chain(fixed);
        all.into_iter().find_map(|(f, at)| find(f, at, id, scroller, above))
    }
}

/// A box that lies above the ordinary ones, in the order of the painter.
struct Over<'f> {
    z: i32,
    frag: &'f Fragment,
    at: (f32, f32),
    port: (f32, f32),
    /// The raised boxes inside stand in the same list.
    flat: bool,
    /// Scrolled boxes around it, from the outside.
    scrollers: Vec<(NodeId, (f32, f32))>,
}

/// Puts boxes in order that stay where they are but belong to others with a
/// place of their own. Such a one lies above whom it belongs to and below what
/// is above that; its own `z-index` only counts among those inside.
fn piled(doc: &Document, styles: &StyleTree, fixed: Vec<Child>) -> Vec<Child> {
    let mut first: HashMap<NodeId, usize> = HashMap::default();
    let mut all: Vec<(Vec<(i32, usize)>, Child)> = Vec::with_capacity(fixed.len());
    for (i, c) in fixed.into_iter().enumerate() {
        let around = doc.upwards(c.frag.node).skip(1);
        let around = around.filter_map(|n| styles.get(n).filter(|s| is_context(s)).map(|s| (n, s.z())));
        let mut path: Vec<_> = around.map(|(n, z)| (z, *first.entry(n).or_insert(i))).collect();
        path.reverse();
        let own = *first.entry(c.frag.node).or_insert(i);
        path.push((c.frag.z(), own));
        all.push((path, c));
    }
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all.into_iter().map(|a| a.1).collect()
}

/// What lies at `p` in a box that others cannot get into, from the top down.
fn hit_context(
    f: &Fragment,
    at: (f32, f32),
    p: (f32, f32),
    port: (f32, f32),
    scrolls: &Scrolls,
    out: &mut Hit,
) -> bool {
    let mut p = p;
    if f.is_away() {
        return false;
    }
    if f.is_box()
        && let Some(m) = f.matrix()
    {
        let Some(back) = effects::invert(m) else { return false };
        let (x, y) = effects::map(back, p.0 - at.0, p.1 - at.1);
        p = (at.0 + x, at.1 + y);
    }
    let mut over = Vec::new();
    collect_over(f, at, p, port, scrolls, &mut Vec::new(), true, &mut over);
    over.sort_by_key(|o| o.z);
    hit_sorted(f, at, p, port, scrolls, over, out)
}

/// The same once the boxes in it are known that lie above or below the rest.
fn hit_sorted(
    f: &Fragment,
    at: (f32, f32),
    p: (f32, f32),
    port: (f32, f32),
    scrolls: &Scrolls,
    mut over: Vec<Over>,
    out: &mut Hit,
) -> bool {
    let split = over.partition_point(|o| o.z < 0);
    let below = over.drain(..split).collect::<Vec<_>>();
    let top = |all: Vec<Over>, out: &mut Hit| {
        all.into_iter().rev().any(|o| {
            let found = if o.flat {
                hit_flow(o.frag, o.at, p, o.port, scrolls, true, out)
            } else {
                hit_context(o.frag, o.at, p, o.port, scrolls, out)
            };
            if found {
                out.scrollers.extend(o.scrollers.into_iter().rev());
            }
            found
        })
    };
    let found = top(over, out)
        || hit_flow(f, at, p, port, scrolls, below.is_empty(), out)
        || !below.is_empty() && (top(below, out) || hit_own(f, at, p, out));
    if found && f.style.scroll && f.is_box() && out.scrollers.last().is_none_or(|s| s.0 != f.node) {
        out.scrollers.push((f.node, f.user_range()));
    }
    found
}

fn is_inside(f: &Fragment, at: (f32, f32), p: (f32, f32)) -> bool {
    let (x, y) = (p.0 - at.0, p.1 - at.1);
    x >= 0.0 && y >= 0.0 && x < f.w && y < f.h
}

#[allow(clippy::too_many_arguments)]
fn collect_over<'f>(
    f: &'f Fragment,
    at: (f32, f32),
    p: (f32, f32),
    port: (f32, f32),
    scrolls: &Scrolls,
    scrollers: &mut Vec<(NodeId, (f32, f32))>,
    top: bool,
    out: &mut Vec<Over<'f>>,
) {
    let clipped = f.style.clip && f.is_box() && !is_inside(f, at, p);
    let scroll = f.style.scroll && f.is_box();
    let port = if scroll { (at.1, at.1 + f.h) } else { port };
    if scroll && !top {
        scrollers.push((f.node, f.scroll_range()));
    }
    for c in &f.children {
        collect_child(f, c, at, Clipped { p, port, scrolls, clipped }, scrollers, out);
    }
    if scroll && !top {
        scrollers.pop();
    }
}

/// Where somebody looks, and whether that is outside of what the box shows.
#[derive(Clone, Copy)]
struct Clipped<'s> {
    p: (f32, f32),
    port: (f32, f32),
    scrolls: &'s Scrolls,
    clipped: bool,
}

fn collect_child<'f>(
    f: &'f Fragment,
    c: &'f Child,
    at: (f32, f32),
    clip: Clipped,
    scrollers: &mut Vec<(NodeId, (f32, f32))>,
    out: &mut Vec<Over<'f>>,
) {
    let Clipped { p, port, scrolls, clipped } = clip;
    let to = f.place(c, at, 1.0, port, scrolls);
    let s = &c.frag.style;
    if !crate::paint::is_raised(&c.frag) {
        if !clipped {
            collect_over(&c.frag, to, p, port, scrolls, scrollers, false, out);
        }
        return;
    }
    // Like in the painter: such boxes escape the clip of other ancestors
    // than their containing block.
    if clipped && !(s.position == Position::Absolute && !f.style.contains_absolute()) {
        return;
    }
    let z = c.frag.z();
    let flat = !crate::paint::is_context(&c.frag);
    out.push(Over { z, frag: &c.frag, at: to, port, flat, scrollers: scrollers.clone() });
    if flat {
        collect_over(&c.frag, to, p, port, scrolls, scrollers, false, out);
    }
}

/// The same for what is in normal order.
fn hit_flow(
    f: &Fragment,
    at: (f32, f32),
    p: (f32, f32),
    port: (f32, f32),
    scrolls: &Scrolls,
    own: bool,
    out: &mut Hit,
) -> bool {
    if f.is_away() {
        return false;
    }
    let (x, y) = (p.0 - at.0, p.1 - at.1);
    if x < f.ink[0] || y < f.ink[1] || x >= f.ink[2] || y >= f.ink[3] {
        return false;
    }
    if f.style.clip && f.is_box() && !is_inside(f, at, p) {
        return false;
    }
    if hit_grip(f, at, p, out) {
        return true;
    }
    let port = if f.style.moves && f.is_box() { (at.1, at.1 + f.h) } else { port };
    let mut children = f.children.iter().rev().filter(|c| !crate::paint::is_raised(&c.frag));
    let found = children.any(|c| hit_flow(&c.frag, f.place(c, at, 1.0, port, scrolls), p, port, scrolls, true, out))
        || own && hit_own(f, at, p, out);
    if found && f.style.scroll && f.is_box() {
        out.scrollers.push((f.node, f.user_range()));
    }
    found
}

/// The same with the last line first.
fn flipped(f: &Arc<Fragment>) -> Arc<Fragment> {
    if matches!(f.kind, FragmentKind::Text { .. }) || f.children.is_empty() {
        return f.clone();
    }
    let turn = |c: &Child| Child { x: c.x, y: f.h - c.y - c.frag.h, frag: flipped(&c.frag) };
    Arc::new(f.with_children(f.children.iter().map(turn).collect()))
}

/// The corner and the size of a part of a box, whose size is that with the border.
pub fn area_of(a: Option<Around>, s: &ComputedStyle, w: f32, h: f32) -> ((f32, f32), (f32, f32)) {
    let b = match a {
        None | Some(Around::Border) => [0.0; 4],
        Some(Around::Margin) => [0, 1, 2, 3].map(|i| -s.margin[i].resolve(Some(0.0)).unwrap_or(0.0)),
        Some(Around::Padding) => s.borders(),
        Some(Around::Content) => {
            let b = s.borders();
            std::array::from_fn(|i| b[i] + s.padding[i].resolve(0.0))
        }
    };
    ((b[3], b[0]), ((w - b[1] - b[3]).max(0.0), (h - b[0] - b[2]).max(0.0)))
}

/// How large the corner is where a box is held to change its size.
pub const GRIP: f32 = 16.0;

fn hit_grip(f: &Fragment, at: (f32, f32), p: (f32, f32), out: &mut Hit) -> bool {
    let corner = (at.0 + f.w - GRIP, at.1 + f.h - GRIP);
    let found = f.is_box() && p.0 >= corner.0 && p.1 >= corner.1 && f.style.has_grip() && is_inside(f, at, p);
    if found {
        out.node = Some(f.node);
        out.pointer = match f.style.words.get(Rule::Resize) {
            "horizontal" | "inline" => "ew-resize",
            "vertical" | "block" => "ns-resize",
            _ => "nwse-resize",
        };
    }
    found
}

fn hit_own(f: &Fragment, at: (f32, f32), p: (f32, f32), out: &mut Hit) -> bool {
    let is_there = !f.style.hidden && !f.style.untouchable && !matches!(f.kind, FragmentKind::Anonymous);
    let found = is_there && is_inside(f, at, p);
    if found {
        (out.node, out.pointer) = (Some(f.node), f.style.pointer);
        if let FragmentKind::Image(data, [x, y, w, h]) = &f.kind
            && let Some(s) = data.inner_page()
        {
            let (px, py) = (p.0 - at.0 - x, p.1 - at.1 - y);
            out.frame = (px >= 0.0 && py >= 0.0 && px < *w && py < *h).then(|| (s.clone(), (px, py)));
        }
    }
    found
}

/// Collapsible margin: the largest positive and most negative part.
#[derive(Clone, Copy, Debug, Default)]
struct Margin {
    pos: f32,
    neg: f32,
}

impl Margin {
    fn new(v: f32) -> Self {
        Margin { pos: v.max(0.0), neg: v.min(0.0) }
    }
    fn join(self, o: Margin) -> Self {
        Margin { pos: self.pos.max(o.pos), neg: self.neg.min(o.neg) }
    }
    fn value(self) -> f32 {
        self.pos + self.neg
    }
}

/// The room a box is laid out in.
#[derive(Clone, Copy, Debug)]
struct Space {
    /// Width of the containing block.
    width: f32,
    /// Its height, when percentages may refer to it.
    height: Option<f32>,
    /// Border box size imposed by the parent (flex, table, insets).
    forced_w: Option<f32>,
    forced_h: Option<f32>,
    /// `width: auto` means shrink-to-fit instead of fill.
    shrink: bool,
    /// Items of flexboxes and grids keep the margins of what is in them.
    alone: bool,
    /// `forced_h` is only what came out: parts of it are parts of nothing.
    loose: bool,
    /// Where the border box lies in the current formatting context.
    origin: (f32, f32),
}

impl Space {
    fn new(width: f32, height: Option<f32>) -> Self {
        Space {
            width,
            height,
            forced_w: None,
            forced_h: None,
            shrink: false,
            alone: false,
            loose: false,
            origin: (0.0, 0.0),
        }
    }
}

/// The boxes directly in `b`, and the inline elements that get one: node, style,
/// and what it is made of.
type Part<'a> = (NodeId, &'a Arc<ComputedStyle>, *const BoxNode);

fn parts(b: &BoxNode) -> Vec<Part<'_>> {
    let of = |b: &Arc<BoxNode>| Arc::as_ptr(b);
    match &b.kind {
        BoxKind::Block(v) | BoxKind::Flex(v) | BoxKind::Grid(v) => {
            v.iter().map(|b| (b.node, &b.style, of(b))).collect()
        }
        BoxKind::Inline(items) => {
            let part = items.iter().filter_map(|i| match i {
                Item::Atomic(b) | Item::OutOfFlow(b) | Item::Float(b) => Some((b.node, &b.style, of(b))),
                Item::Open { node, style } if style.is_lifted() => Some((*node, style, std::ptr::null())),
                _ => None,
            });
            part.collect()
        }
        _ => Vec::new(),
    }
}

/// Between which children of `b` the out-of-flow boxes belong. Those from
/// deeper inside go along with the next one that is a child itself.
fn ranks_of(b: &BoxNode, queue: &[Pending]) -> Vec<usize> {
    if queue.is_empty() {
        return Vec::new();
    }
    let places: HashMap<*const BoxNode, usize> = parts(b).into_iter().enumerate().map(|(i, c)| (c.2, i)).collect();
    let mut next = usize::MAX;
    let mut ranks: Vec<usize> = queue
        .iter()
        .rev()
        .map(|p| {
            next = places.get(&(&raw const *p.b)).copied().unwrap_or(next);
            next
        })
        .collect();
    ranks.reverse();
    ranks
}

/// Puts the positioned boxes among the others in the order of the document,
/// which decides what lies on top.
fn mix(b: &BoxNode, children: &mut Vec<Child>, adopted: Vec<(usize, Child)>) {
    if adopted.first().is_none_or(|(rank, _)| *rank == usize::MAX) {
        children.extend(adopted.into_iter().map(|(_, c)| c));
        return;
    }
    let name = |node: NodeId, style: &Arc<ComputedStyle>| (node, Arc::as_ptr(style));
    let places: HashMap<_, usize> = parts(b).into_iter().enumerate().map(|(i, c)| (name(c.0, c.1), i)).collect();
    let mut adopted = adopted.into_iter().peekable();
    for c in std::mem::take(children) {
        if let Some(place) = places.get(&name(c.frag.node, &c.frag.style)) {
            while let Some((_, a)) = adopted.next_if(|(rank, _)| rank < place) {
                children.push(a);
            }
        }
        children.push(c);
    }
    children.extend(adopted.map(|(_, c)| c));
}

/// Whether nothing inside of this box can get between those outside.
fn is_context(s: &ComputedStyle) -> bool {
    s.is_positioned() && s.z_index.is_some()
        || matches!(s.position, Position::Fixed | Position::Sticky)
        || s.layer.is_some()
        || s.opacity < 1.0
}

/// An out-of-flow box waiting for its containing block, at its static position.
#[derive(Clone, Copy)]
struct Pending<'a> {
    b: &'a BoxNode,
    x: f32,
    y: f32,
    /// How opaque those are together that it was in and is not any more.
    fade: f32,
    /// The same for `z-index`: the place of the outermost one that has any.
    over: Option<i32>,
}

#[derive(Clone)]
struct Out<'a> {
    frag: Arc<Fragment>,
    top: Margin,
    bottom: Margin,
    /// No content, border or height: the margins above and below touch.
    through: bool,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    /// How far notes to a text (`ruby`) reach above the first baseline, and
    /// how far they or the letters reach below the last one.
    notes: (f32, f32),
    pending: Vec<Pending<'a>>,
}

/// Contents of a box: children relative to the content box.
#[derive(Default)]
struct Inner<'a> {
    children: Vec<Child>,
    height: f32,
    /// As high as the lines of a flexbox would be by themselves.
    least: f32,
    top: Margin,
    bottom: Margin,
    through: bool,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    /// How far notes to a text (`ruby`) reach above the first baseline, and
    /// how far they or the letters reach below the last one.
    notes: (f32, f32),
    pending: Vec<Pending<'a>>,
}

type SpaceKey = (usize, [u32; 5]);

struct Ctx<'a> {
    text: &'a dyn TextBackend,
    images: &'a changes::Pictures,
    /// Flex and table layout measure boxes repeatedly; without these caches
    /// nested containers would take exponential time.
    outs: RefCell<HashMap<SpaceKey, Out<'a>>>,
    /// The height of the window.
    high: f32,
    /// Tracks for the grids inside of others that are being laid out.
    lent: RefCell<HashMap<usize, grid::BothLent>>,
    intrinsic: RefCell<HashMap<(usize, u32), (f32, f32)>>,
    /// What percentages of a height refer to where the work is right now.
    around: Cell<Option<f32>>,
    floats: RefCell<Floats>,
    /// Results of the last layout, and which elements they are wrong for.
    before: Option<(&'a Kept, &'a HashSet<NodeId>)>,
    kept: RefCell<Kept>,
    doc: &'a Document,
    styles: &'a StyleTree,
    /// Where the page and the boxes in it are scrolled to.
    scrolls: &'a (f32, Scrolls),
    /// Boxes whose place depends on that.
    follows: RefCell<Vec<NodeId>>,
    /// How many more places may be tried for them. Such boxes inside of each
    /// other would take exponential time.
    tries: Cell<u32>,
}

type KeptKey = (NodeId, Display, [u32; 5]);

struct KeptOut {
    marker: Option<String>,
    frag: Arc<Fragment>,
    top: Margin,
    bottom: Margin,
    through: bool,
    baselines: (Option<f32>, Option<f32>),
    notes: (f32, f32),
}

/// Boxes of the last layout. What did not change is used again, so a small
/// change in a long page is a small amount of work.
#[derive(Default)]
pub struct Kept {
    outs: HashMap<KeptKey, KeptOut>,
    intrinsic: HashMap<(NodeId, Display, u32), (f32, f32)>,
    /// Which of the places that a box may have is good, and which one was when
    /// the user saw it last.
    trying: Tried,
    tried: Tried,
    /// What the boxes are made of.
    boxes: RefCell<HashMap<NodeId, boxes::KeptBox>>,
}

type Tried = HashMap<NodeId, (Arc<ComputedStyle>, usize)>;

impl Kept {
    /// Whether a box has more than one place where it may be.
    pub fn has_tried(&self) -> bool {
        !self.tried.is_empty()
    }

    /// What there is now is shown to the user.
    pub fn show(&mut self) {
        self.tried.clone_from(&self.trying);
    }

    pub fn is_empty(&self) -> bool {
        self.outs.is_empty()
    }
}

/// Horizontal and vertical edges of a box.
#[derive(Clone, Copy)]
struct Edges {
    margin: [f32; 4],
    border: [f32; 4],
    padding: [f32; 4],
}

impl Edges {
    fn new(s: &ComputedStyle, base: f32) -> Self {
        Edges {
            margin: std::array::from_fn(|i| s.margin[i].resolve(Some(base)).unwrap_or(0.0)),
            border: s.borders(),
            padding: std::array::from_fn(|i| s.padding[i].resolve(base).max(0.0)),
        }
    }
    fn left(&self) -> f32 {
        self.border[3] + self.padding[3]
    }
    fn top(&self) -> f32 {
        self.border[0] + self.padding[0]
    }
    fn horizontal(&self) -> f32 {
        self.left() + self.border[1] + self.padding[1]
    }
    fn vertical(&self) -> f32 {
        self.top() + self.border[2] + self.padding[2]
    }
    fn margin_h(&self) -> f32 {
        self.margin[1] + self.margin[3]
    }
    fn margin_v(&self) -> f32 {
        self.margin[0] + self.margin[2]
    }
}

/// Address of the picture in an `<img>`.
pub fn image_source(doc: &Document, id: NodeId, v: Viewport) -> Option<&str> {
    if doc.tag(id) == Some("video") {
        return doc.attr(id, "poster").filter(|s| !s.trim().is_empty());
    }
    crate::srcset::choose(doc, id, v, crate::page::density()).map(|c| c.0)
}

/// How many pixels of that file lie on one of the page.
pub fn image_density(doc: &Document, id: NodeId, v: Viewport) -> f32 {
    let found = crate::srcset::choose(doc, id, v, crate::page::density());
    found.filter(|_| doc.tag(id) == Some("img")).map_or(1.0, |c| c.1.max(0.001))
}

/// The size a `<canvas>` has according to its attributes.
pub fn canvas_size(doc: &Document, id: NodeId) -> (u32, u32) {
    let side = |name: &str, usual: u32| {
        let text = doc.attr(id, name).unwrap_or_default().trim_start();
        let text = text.strip_prefix('+').unwrap_or(text);
        let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        text[..end].parse().unwrap_or(usual)
    };
    (side("width", 300), side("height", 150))
}

pub fn layout(
    doc: &Document,
    styles: &StyleTree,
    resources: &Resources,
    viewport: Viewport,
    text: &dyn TextBackend,
) -> Layout {
    layout_again(doc, styles, resources, viewport, text, None).0
}

/// Lays out a changed page. `before` is what the last layout left, with all
/// elements in which something is different now.
pub fn layout_again(
    doc: &Document,
    styles: &StyleTree,
    resources: &Resources,
    viewport: Viewport,
    text: &dyn TextBackend,
    before: Option<(&Kept, &HashSet<NodeId>)>,
) -> (Layout, Kept) {
    let kept = before.map_or_else(HashMap::default, |b| b.0.boxes.take());
    let builder = boxes::Builder {
        doc,
        styles,
        resources,
        text,
        viewport,
        boxes: RefCell::new(kept),
        first: RefCell::default(),
        line: RefCell::default(),
        ready: RefCell::default(),
        elsewhere: Default::default(),
        renewed: RefCell::default(),
        stale: before.map(|b| b.1),
    };
    let root = builder.root();
    let boxes = builder.boxes;
    // Those that got or lost the first line of a block around them.
    let mut stale = builder.renewed.take();
    if let Some((_, s)) = before.filter(|_| !stale.is_empty()) {
        stale.extend(s.iter().copied());
    }
    let before = before.map(|(k, s)| (k, if stale.is_empty() { s } else { &stale }));
    let ctx = Ctx {
        text,
        images: &resources.images,
        outs: RefCell::default(),
        lent: RefCell::default(),
        high: viewport.height,
        intrinsic: RefCell::default(),
        around: Cell::new(None),
        floats: RefCell::default(),
        before,
        kept: RefCell::new(before.map_or_else(Kept::default, |(k, _)| Kept {
            trying: k.trying.clone(),
            tried: k.tried.clone(),
            ..Kept::default()
        })),
        doc,
        styles,
        scrolls: &resources.state.scrolls,
        follows: RefCell::default(),
        tries: Cell::new(2000),
    };
    let mut out = ctx.layout(&root, Space::new(viewport.width, Some(viewport.height)));
    let offset = out.top.value();
    let [left, right] = [3, 1].map(|i: usize| root.style.margin[i].resolve(Some(viewport.width)));
    let free = (viewport.width - out.frag.w).max(0.0);
    let left = match (left, right) {
        (Some(l), _) => l,
        (None, Some(r)) => free - r,
        (None, None) => free / 2.0,
    };
    let mut children = vec![Child { x: left, y: offset, frag: out.frag.clone() }];
    out.pending.iter_mut().for_each(|p| (p.x, p.y) = (p.x + left, p.y + offset));

    // Whatever found no positioned ancestor refers to the initial containing block.
    let mut fixed = Vec::new();
    let mut queue = std::mem::take(&mut out.pending);
    // Taken from the end: first the one that comes first in the page.
    queue.reverse();
    // Those that lie next to others come after them.
    let mut tied = VecDeque::new();
    let (down, across) = (ctx.scrolls.0, left_of(&ctx.scrolls.1));
    loop {
        let (p, place) = match queue.pop() {
            Some(p) if anchor::is_tied(&p.b.style) => {
                let list = if p.b.style.position == Position::Fixed { &mut fixed } else { &mut children };
                tied.push_back((p, list.len()));
                list.push(Child {
                    x: 0.0,
                    y: 0.0,
                    frag: Arc::new(Fragment::new(p.b.node, &p.b.style, 0.0, 0.0, FragmentKind::Anonymous, Vec::new())),
                });
                continue;
            }
            Some(p) => (p, None),
            None => match tied.pop_front() {
                Some((p, i)) => (p, Some(i)),
                None => break,
            },
        };
        let is_fixed = p.b.style.position == Position::Fixed;
        // Dialogs and popovers lie above the page and do not know where they
        // would be in it.
        let on_top = || TOP.iter().any(|a| doc.attr(p.b.node, a).is_some());
        let p = if is_fixed && p.b.own && on_top() { Pending { x: 0.0, y: 0.0, ..p } } else { p };
        let (c, nested) = if place.is_some() {
            let v = viewport.height;
            let (page, over) = if is_fixed { ((across, -down), (0.0, 0.0)) } else { ((0.0, 0.0), (-across, down)) };
            let port = if is_fixed { (0.0, v) } else { (down, down + v) };
            let near = [
                anchor::Near { boxes: &children, at: page, port, moves: is_fixed },
                anchor::Near { boxes: &fixed, at: over, port, moves: !is_fixed },
            ];
            ctx.place_tied(p, viewport.width, v, &near)
        } else {
            ctx.place_out_of_flow(p, viewport.width, viewport.height)
        };
        queue.extend(nested.into_iter().rev());
        let list = if is_fixed { &mut fixed } else { &mut children };
        match place {
            Some(i) => list[i] = c,
            None => {
                if is_fixed && let Some(b) = backdrop(styles, c.frag.node, c.frag.z(), viewport) {
                    list.push(b);
                }
                list.push(c);
            }
        }
    }
    if fixed.iter().any(|c| c.frag.over.is_some()) {
        fixed = piled(doc, styles, fixed);
    }

    let order = Arc::new(Order::new(doc, styles, &children[1..], &fixed));

    // The background of the root, or else of the body, covers the whole canvas.
    let canvas = ["html", "body"].into_iter().find_map(|tag| {
        let id = doc.find(tag)?;
        let s = styles.get(id)?;
        let paints = s.background_color().alpha() > 0 || s.layers.as_ref().is_some_and(|l| l.has_image());
        paints.then(|| (id, s.clone()))
    });
    let background =
        canvas.as_ref().map(|(_, s)| s.background_color()).filter(|c| c.alpha() > 0).unwrap_or_else(|| {
            let root = doc.find("html").and_then(|n| styles.get(n));
            let dark = root.is_some_and(|s| color::is_dark(s.words.get(Rule::Scheme)));
            if dark { Color(0xFF12_1212) } else { Color::WHITE }
        });
    let height = out.frag.h + offset + out.bottom.value();
    let wrap = Fragment::new(
        Document::ROOT,
        ComputedStyle::initial(),
        viewport.width,
        height.max(viewport.height),
        FragmentKind::Anonymous,
        children,
    );
    let (width, height) = wrap.content;
    let mut kept = ctx.kept.take();
    kept.boxes = boxes;
    let snaps = wrap.snaps || fixed.iter().any(|c| c.frag.snaps);
    let layout = Layout {
        viewport,
        root: Arc::new(wrap),
        fixed,
        order,
        width,
        height,
        room: room(doc, styles, width, viewport),
        locked: hides(doc, styles, 1),
        background,
        selection: ["body", "html"].iter().find_map(|t| {
            let s = styles.pseudo(doc.find(t)?, Pseudo::Selection)?;
            Some(s.background_color()).filter(|c| c.alpha() > 0)
        }),
        canvas,
        images: resources.images.clone(),
        fonts: resources.fonts.clone(),
        lit: None,
        follows: ctx.follows.take(),
        snaps,
        veil: None,
    };
    (layout, kept)
}

/// What covers the page below a box on top of it.
fn backdrop(styles: &StyleTree, node: NodeId, z: i32, v: Viewport) -> Option<Child> {
    let mut s = ComputedStyle::clone(styles.pseudo(node, Pseudo::Backdrop)?);
    if s.display == Display::None {
        return None;
    }
    (s.position, s.z_index) = (Position::Fixed, Some(z));
    let frag = Fragment::new(node, &Arc::new(s), v.width, v.height, FragmentKind::Box, Vec::new());
    Some(Child { x: 0.0, y: 0.0, frag: Arc::new(Fragment { covers: true, ..frag }) })
}

/// Attributes that the scripts of the browser set.
const TOP: [&str; 2] = ["data-fastshark-popover", "data-fastshark-modal"];

/// Whether the page hides what is too large: sideways, or up and down. `<html>`
/// has a say in it, or else `<body>`.
fn hides(doc: &Document, styles: &StyleTree, axis: usize) -> bool {
    let of = |tag: &str| doc.find(tag).and_then(|n| styles.get(n)).map(|s| s.used_overflow());
    let said = ["html", "body"].into_iter().filter_map(of).find(|o| *o != [Overflow::Visible; 2]);
    said.is_some_and(|o| matches!(o[axis], Overflow::Hidden | Overflow::Clip))
}

/// How far a page of this width can move sideways.
fn room(doc: &Document, styles: &StyleTree, width: f32, viewport: Viewport) -> f32 {
    let room = if hides(doc, styles, 0) { 0.0 } else { (width - viewport.width).max(0.0) };
    if room < 1.0 { 0.0 } else { room }
}

fn relative_offset(s: &ComputedStyle, w: f32, h: Option<f32>) -> (f32, f32) {
    if s.position != Position::Relative {
        return (0.0, 0.0);
    }
    let get = |i: usize, base: Option<f32>| s.inset[i].resolve(base);
    let x = get(3, Some(w)).or_else(|| get(1, Some(w)).map(|v| -v)).unwrap_or(0.0);
    let y = get(0, h).or_else(|| get(2, h).map(|v| -v)).unwrap_or(0.0);
    (x, y)
}

/// Puts a box out of the flow in its place, and what left it in turn.
fn settle<'a>(p: Pending<'a>, out: Out<'a>, (x, y): (f32, f32)) -> (Child, Vec<Pending<'a>>) {
    let nested = out.pending.iter().map(|n| Pending {
        x: n.x + x,
        y: n.y + y,
        fade: n.fade * p.fade,
        over: p.over.or(n.over),
        ..*n
    });
    let nested = nested.collect();
    let mut frag = out.frag;
    if p.fade < 1.0 || p.over.is_some() {
        frag = Arc::new(Fragment { fade: p.fade, over: p.over, ..Fragment::clone(&frag) });
    }
    (Child { x, y, frag }, nested)
}

/// A box that is so many times wider than high, without what is `around` it.
#[derive(Clone, Copy)]
struct Shape {
    ratio: f32,
    around: (f32, f32),
}

impl Shape {
    fn height(&self, w: f32) -> f32 {
        (w - self.around.0).max(0.0) / self.ratio + self.around.1
    }

    fn width(&self, h: f32) -> f32 {
        (h - self.around.1).max(0.0) * self.ratio + self.around.0
    }
}

impl<'a> Ctx<'a> {
    /// Applies `min-width`/`max-width` to a border box width.
    fn clamp_width(&self, b: &'a BoxNode, w: f32, base: f32, e: &Edges) -> f32 {
        let (min, max) = self.limits(b, base, e);
        w.min(max).max(min)
    }

    /// The smallest and the largest width of a border box.
    fn limits(&self, b: &'a BoxNode, base: f32, e: &Edges) -> (f32, f32) {
        let s = &b.style;
        let extra = if s.border_box { 0.0 } else { e.horizontal() };
        let get = |v: &Size| match v {
            Size::Len(l) => Some(l.resolve(base) + extra),
            Size::Auto | Size::Mix(..) => None,
            Size::MinContent => Some(self.intrinsic(b).0 - e.margin_h()),
            Size::MaxContent | Size::FitContent => Some(self.intrinsic(b).1 - e.margin_h()),
        };
        let max = get(&s.max_width).unwrap_or(f32::INFINITY);
        (get(&s.min_width).unwrap_or(0.0).max(e.horizontal()), max)
    }

    fn clamp_height(&self, s: &ComputedStyle, h: f32, base: Option<f32>, e: &Edges) -> f32 {
        let (min, max) = self.limits_h(s, base, e);
        h.min(max).max(min)
    }

    fn limits_h(&self, s: &ComputedStyle, base: Option<f32>, e: &Edges) -> (f32, f32) {
        let extra = if s.border_box { 0.0 } else { e.vertical() };
        let max = s.max_height.resolve(base).map_or(f32::INFINITY, |v| v + extra);
        (s.min_height.resolve(base).map_or(0.0, |v| v + extra).max(e.vertical()), max)
    }

    /// Border box width from the `width` property alone.
    fn specified_width(&self, b: &'a BoxNode, base: f32, e: &Edges) -> Option<f32> {
        let s = &b.style;
        match &s.width {
            Size::Len(l) => {
                Some((l.resolve(base) + if s.border_box { 0.0 } else { e.horizontal() }).max(e.horizontal()))
            }
            Size::Auto => None,
            Size::MinContent => Some(self.intrinsic(b).0 - e.margin_h()),
            Size::MaxContent => Some(self.intrinsic(b).1 - e.margin_h()),
            Size::FitContent => Some(self.fit_content(b, base, e)),
            Size::Mix(l, share) => {
                let fills = s.display == Display::Block && s.float == Float::None && !s.is_out_of_flow();
                let full = if fills { base - e.margin_h() } else { self.fit_content(b, base, e) };
                let around = if s.border_box { 0.0 } else { e.horizontal() * (1.0 - share) };
                Some((l.resolve(base) + around + full * share).max(e.horizontal()))
            }
        }
    }

    fn specified_height(&self, s: &ComputedStyle, base: Option<f32>, e: &Edges) -> Option<f32> {
        s.height.resolve(base).map(|h| (h + if s.border_box { 0.0 } else { e.vertical() }).max(e.vertical()))
    }

    fn fit_content(&self, b: &'a BoxNode, available: f32, e: &Edges) -> f32 {
        let (min, max) = self.intrinsic(b);
        max.min(available).max(min) - e.margin_h()
    }

    fn layout(&self, b: &'a BoxNode, space: Space) -> Out<'a> {
        // Floats shape everything in their formatting context, so only boxes
        // that are independent of them can be remembered.
        let root = space.alone || b.is_formatting_root() || space.forced_w.is_some() || space.forced_h.is_some();
        if !root && (b.has_floats || !self.floats.borrow().is_empty()) {
            return self.layout_uncached(b, space);
        }
        let bits = |v: Option<f32>| v.map_or(u32::MAX, f32::to_bits);
        let key = (
            b as *const BoxNode as usize,
            [
                space.width.to_bits(),
                bits(space.height),
                bits(space.forced_w),
                bits(space.forced_h),
                u32::from(space.shrink) | u32::from(space.alone) << 1 | u32::from(space.loose) << 2,
            ],
        );
        if let Some(o) = self.outs.borrow().get(&key) {
            return o.clone();
        }
        let kept_key = (b.node, b.style.display, key.1);
        if let Some(o) = self.unchanged(b, &kept_key) {
            self.outs.borrow_mut().insert(key, o.clone());
            return o;
        }
        let outer = root.then(|| self.floats.take());
        let out = self.layout_uncached(b, space);
        if let Some(f) = outer {
            self.floats.replace(f);
        }
        if b.own && out.pending.is_empty() {
            let kept = KeptOut {
                marker: b.marker.clone(),
                frag: out.frag.clone(),
                top: out.top,
                bottom: out.bottom,
                through: out.through,
                baselines: (out.first_baseline, out.last_baseline),
                notes: out.notes,
            };
            self.kept.borrow_mut().outs.insert(kept_key, kept);
        }
        self.outs.borrow_mut().insert(key, out.clone());
        out
    }

    /// The result of the last layout, if nothing in the box has changed.
    fn unchanged(&self, b: &'a BoxNode, key: &KeptKey) -> Option<Out<'a>> {
        let (before, stale) = self.before?;
        let k = before.outs.get(key).filter(|k| b.own && k.marker == b.marker && !stale.contains(&b.node))?;
        let out = Out {
            frag: k.frag.clone(),
            top: k.top,
            bottom: k.bottom,
            through: k.through,
            first_baseline: k.baselines.0,
            last_baseline: k.baselines.1,
            notes: k.notes,
            pending: Vec::new(),
        };
        let again = KeptOut { marker: b.marker.clone(), frag: k.frag.clone(), ..*k };
        self.kept.borrow_mut().outs.insert(*key, again);
        Some(out)
    }

    fn layout_uncached(&self, b: &'a BoxNode, space: Space) -> Out<'a> {
        let before = self.around.replace(space.height);
        let out = self.layout_inside(b, space);
        self.around.set(before);
        out
    }

    fn layout_inside(&self, b: &'a BoxNode, space: Space) -> Out<'a> {
        let s = &b.style;
        let mut e = Edges::new(s, space.width);
        if let BoxKind::Image { natural, .. } = &b.kind {
            return self.replaced(b, *natural, space, &e);
        }
        if let BoxKind::Turned(inner, way) = &b.kind {
            return self.turned(b, inner, *way, space, &e);
        }
        let is_table = matches!(b.kind, BoxKind::Table(_));
        let shape = self.shape(b, &e).filter(|_| !is_table);
        let given_h = space.forced_h.or_else(|| self.specified_height(s, space.height, &e));
        let w = match space.forced_w {
            Some(w) => w.max(e.horizontal()),
            None => {
                let w = self.specified_width(b, space.width, &e);
                let by_height = || {
                    let h = self.clamp_height(s, given_h?, space.height, &e);
                    // What is inside has to fit.
                    let least = if s.min_width.is_auto() && !s.is_scroll_box() { self.content_width(b).0 } else { 0.0 };
                    Some(shape?.width(h).max(least + e.horizontal()))
                };
                // As wide as its contents would be: here the height says that.
                let by_content = matches!(s.width, Size::MinContent | Size::MaxContent | Size::FitContent);
                let w = w.filter(|_| !by_content).or_else(by_height).or(w).unwrap_or_else(|| {
                    // Buttons are as wide as what is in them.
                    if space.shrink || is_table || b.center_content {
                        let w = self.fit_content(b, space.width, &e);
                        if is_table { w } else { self.width_by_shape(b, s, w, None, space.height, &e) }
                    } else {
                        space.width - e.margin_h()
                    }
                });
                let w = self.clamp_width(b, w, space.width, &e);
                // Tables never get narrower than their columns.
                if is_table { w.max(self.intrinsic(b).0 - e.margin_h()) } else { w }
            }
        };
        let cw = (w - e.horizontal()).max(0.0);
        let legend = b.legend.as_ref().map(|l| {
            let out = self.layout(l, Space { shrink: true, ..Space::new(cw, None) });
            let m = Edges::new(&l.style, cw);
            let (high, line) = (out.frag.h + m.margin_v(), e.border[0]);
            e.padding[0] += (high - line).max(0.0);
            let auto = |i: usize| l.style.margin[i].is_auto();
            let room = (cw - out.frag.w - m.margin_h()).max(0.0);
            let shift = match (auto(3), auto(1)) {
                (true, true) => room / 2.0,
                (true, false) => room,
                _ if s.rtl && !auto(1) => room,
                _ => 0.0,
            };
            let x = e.left() + m.margin[3] + shift;
            let y = m.margin[0] + ((line - high) / 2.0).max(0.0);
            let gap = Box::new([((high - line) / 2.0).max(0.0), x, x + out.frag.w]);
            (Child { x, y, frag: out.frag }, gap)
        });
        let by_width = shape.filter(|_| given_h.is_none()).map(|r| r.height(w));
        let definite = given_h.or(by_width);
        let ch = definite.map(|h| (self.clamp_height(s, h, space.height, &e) - e.vertical()).max(0.0));
        let min_h = (self.clamp_height(s, 0.0, space.height, &e) - e.vertical()).max(0.0);

        let root = space.alone || b.is_formatting_root() || space.forced_h.is_some() || space.forced_w.is_some();
        let simple = matches!(b.kind, BoxKind::Block(_) | BoxKind::Inline(_));
        let ch = ch.filter(|_| !(space.loose && simple));
        // An inline element around blocks has no height to which they could refer.
        let ch = ch.or(space.height.filter(|_| b.thin));
        // Neither has any in a page from before the standards, whose outermost
        // boxes fill the window.
        let old = self.doc.quirks && s.height.is_auto() && space.forced_h.is_none() && !s.is_out_of_flow();
        let fills = old && b.own && matches!(self.doc.tag(b.node), Some("html" | "body"));
        let least = space.height.filter(|_| fills).map(|h| (h - e.margin_v() - e.vertical()).max(0.0));
        let ch = ch.or(least).or(space.height.filter(|_| old && simple && !space.shrink && !space.alone));
        self.around.set(ch);
        let origin = if root { (0.0, 0.0) } else { (space.origin.0 + e.left(), space.origin.1 + e.top()) };
        let mut inner = match &b.kind {
            BoxKind::Block(_) | BoxKind::Inline(_) if s.columns.is_some() => self.in_columns(b, cw, ch),
            BoxKind::Block(children) => {
                let top = !root && e.top() == 0.0;
                let bottom = !root && e.border[2] + e.padding[2] == 0.0 && definite.is_none() && min_h == 0.0;
                self.block_children(b, children, cw, ch, (top, bottom), origin)
            }
            BoxKind::Inline(items) => self.inline(b, items, cw, ch, origin),
            BoxKind::Grid(items) => self.grid(b, items, cw, ch, min_h),
            BoxKind::Flex(items) => self.flex(b, items, cw, ch, min_h),
            BoxKind::Table(t) => self.table(b, t, cw, ch),
            BoxKind::Math(m) => self.formula(b, m, cw),
            BoxKind::Image { .. } | BoxKind::Turned(..) => Inner::default(),
        };
        let most = self.limits_h(s, space.height, &e).1 - e.vertical();
        if definite.is_none() && inner.height > most + 0.01 {
            // The items share what `max-height` leaves.
            match &b.kind {
                BoxKind::Grid(items) if grid::shares_height(s) => {
                    inner = self.grid(b, items, cw, Some(most.max(0.0)), min_h);
                }
                BoxKind::Flex(items) => inner = self.flex(b, items, cw, Some(most.max(0.0)), min_h),
                _ => {}
            }
        }
        if root {
            // Formatting contexts contain their floats.
            inner.height = inner.height.max(self.floats.borrow().bottom(Clear::Both));
        }
        if let [_, Some(h)] = s.own_size() {
            inner.height = h;
        }
        self.trim_lines(s, b, &mut inner);
        self.place_note(s, &mut inner);
        let mut auto_h = inner.height + e.vertical();
        let lowest = match &b.kind {
            BoxKind::Grid(_) | BoxKind::Flex(_) => {
                let end = |c: &Child| c.y + c.frag.h + c.frag.style.margin[2].resolve(Some(cw)).unwrap_or(0.0);
                inner.children.iter().map(end).fold(0.0, f32::max)
            }
            _ => inner.height,
        };
        if let Size::Mix(l, share) = &s.height {
            // On its way from or to the automatic height.
            let around = if s.border_box { 0.0 } else { e.vertical() * (1.0 - share) };
            auto_h = (l.resolve(space.height.unwrap_or(0.0)) + around + auto_h * share).max(e.vertical());
        }
        let h = match space.forced_h {
            Some(h) => h.max(e.vertical()),
            None => {
                auto_h = auto_h.max(inner.least.max(least.unwrap_or(0.0)) + e.vertical());
                let least = by_width.is_some() && s.min_height.is_auto() && !s.is_scroll_box();
                let h = definite.map_or(auto_h, |h| if least { h.max(auto_h) } else { h });
                let h = self.clamp_height(s, h, space.height, &e);
                if is_table { h.max(auto_h) } else { h }
            }
        };
        let down = match s.align_content {
            Align::Center => 0.5,
            Align::End => 1.0,
            _ => 0.0,
        };
        if down > 0.0 && h > auto_h && matches!(b.kind, BoxKind::Block(_) | BoxKind::Inline(_)) {
            let dy = (h - auto_h) * down;
            inner.children.iter_mut().for_each(|c| c.y += dy);
            inner.pending.iter_mut().for_each(|p| p.y += dy);
            inner.first_baseline = inner.first_baseline.map(|v| v + dy);
            inner.last_baseline = inner.last_baseline.map(|v| v + dy);
        }
        // Fields do so even with lines that are too high for them.
        if b.center_content && (h > auto_h || h < auto_h && self.doc.tag(b.node) == Some("input")) {
            // Buttons centre their label vertically.
            let dy = ((h - auto_h) / 2.0).trunc();
            inner.children.iter_mut().for_each(|c| c.y += dy);
            if matches!(b.kind, BoxKind::Block(_) | BoxKind::Inline(_)) {
                inner.pending.iter_mut().for_each(|p| p.y += dy);
            }
            inner.first_baseline = inner.first_baseline.map(|v| v + dy);
            inner.last_baseline = inner.last_baseline.map(|v| v + dy);
        }
        if let Some(c) = &b.caret {
            let first = inner.children.first().map_or(0.0, |c| c.y);
            let lines = Lines::new(&inner.children, (0.0, 0.0), &c.shown, (0.0, first), s, self.text);
            let (x, y, _) = lines.at(c.caret);
            let m = self.text.metrics(s);
            // Long text slides to the left to keep the cursor in view.
            let slide = if c.shown.contains('\n') { 0.0 } else { (x - cw + 2.0).max(0.0) };
            let bar = |[x, y, w, h]: [f32; 4], color: Color| {
                let mut style = ComputedStyle::initial().child();
                style.background = Some(color);
                let f = Fragment::new(b.node, &Arc::new(style), w, h, FragmentKind::Box, Vec::new());
                Child { x: x - slide, y, frag: Arc::new(f) }
            };
            let range = c.caret.min(c.anchor)..c.caret.max(c.anchor);
            // Below of the letters, or in front of all.
            let below: Vec<Child> = lines.areas(&range).into_iter().map(|a| bar(a, SELECTED)).collect();
            let color = match s.words.get(Rule::Caret) {
                "auto" => s.color,
                _ => s.words.color(Rule::Caret, s.color),
            };
            let cursor = range.is_empty().then(|| bar([x, y, 1.0, m.ascent + m.descent], color));
            inner.children.iter_mut().for_each(|c| c.x -= slide);
            inner.children.splice(0..0, below);
            inner.children.extend(cursor);
        }
        let (dx, dy) = (e.left(), e.top());
        for c in &mut inner.children {
            c.x += dx;
            c.y += dy;
        }
        for p in &mut inner.pending {
            p.x += dx;
            p.y += dy;
        }
        let gap = legend.map(|(c, gap)| {
            inner.children.push(c);
            gap
        });
        let baseline = |v: Option<f32>| v.map(|v| v + dy);
        let (mut first, mut last) = (baseline(inner.first_baseline), baseline(inner.last_baseline));
        if b.center_content && last.is_none() {
            // An empty button stands on the line as if there were text.
            (first, last) = (Some(h - e.border[2] - e.padding[2]), Some(h - e.border[2] - e.padding[2]));
        }
        if let Some(m) = b.marker.as_ref().filter(|_| !s.list_inside) {
            let mut c = self.marker(b, m, dx, dy, first);
            if b.style.rtl {
                // On the other side of the contents.
                c.x = 2.0 * dx + cw - c.x - c.frag.w;
            }
            inner.children.push(c);
        }
        // Positioned boxes adopt the out-of-flow descendants.
        let mut pending = std::mem::take(&mut inner.pending);
        if s.contains_absolute() {
            let mut queue: Vec<Pending> = Vec::new();
            pending.retain(|p| {
                let own = p.b.style.position == Position::Absolute || s.contains_fixed();
                if own {
                    queue.push(*p);
                }
                !own
            });
            let ranks = ranks_of(b, &queue);
            let mut adopted: Vec<(usize, Child)> = Vec::with_capacity(queue.len());
            // Those that lie next to others come after them.
            let mut all: Vec<_> = queue.into_iter().zip(ranks).enumerate().collect();
            all.sort_by_key(|(_, (p, _))| anchor::is_tied(&p.b.style));
            let mut places = Vec::with_capacity(all.len());
            for (i, (p, rank)) in all {
                places.push(i);
                let (bl, bt) = (e.border[3], e.border[0]);
                let shifted = Pending { x: p.x - bl, y: p.y - bt, ..p };
                let (pw, ph) = (w - bl - e.border[1], h - bt - e.border[2]);
                let (mut c, nested) = if anchor::is_tied(&p.b.style) {
                    let done: Vec<Child> = adopted.iter().map(|(_, c)| c.clone()).collect();
                    let near = |boxes| anchor::Near { boxes, at: (-bl, -bt), port: (f32::MIN, f32::MAX), moves: false };
                    self.place_tied(shifted, pw, ph, &[near(&inner.children), near(&done)])
                } else {
                    self.place_out_of_flow(shifted, pw, ph)
                };
                c.x += bl;
                c.y += bt;
                pending.extend(nested.into_iter().map(|n| Pending { x: n.x + bl, y: n.y + bt, ..n }));
                adopted.push((rank, c));
            }
            let mut adopted: Vec<_> = places.into_iter().zip(adopted).collect();
            adopted.sort_by_key(|(i, _)| *i);
            mix(b, &mut inner.children, adopted.into_iter().map(|(_, a)| a).collect());
        }
        // Who leaves a translucent box stays as translucent, and in its place
        // among the others.
        let leaks = is_context(s) && !b.anonymous && !pending.is_empty();
        if leaks {
            pending.iter_mut().for_each(|p| (p.fade, p.over) = (p.fade * s.opacity, Some(s.z())));
        }
        let flow = lowest + dy + e.padding[2];
        let through = inner.through && h == 0.0 && !b.is_formatting_root();
        let kind = if b.anonymous { FragmentKind::Anonymous } else { FragmentKind::Box };
        let out = Out {
            frag: Arc::new(Fragment { leaks, flow, gap, ..Fragment::new(b.node, s, w, h, kind, inner.children) }),
            top: Margin::new(e.margin[0]).join(inner.top),
            bottom: Margin::new(e.margin[2]).join(inner.bottom),
            through,
            first_baseline: first,
            last_baseline: last,
            notes: inner.notes,
            pending,
        };
        match &b.kind {
            BoxKind::Table(t) if !t.captions.is_empty() => self.with_captions(t, out),
            _ => out,
        }
    }

    /// A box with text from top to bottom is laid out like any other, and
    /// turned afterwards.
    fn turned(&self, b: &'a BoxNode, inner: &'a BoxNode, way: Way, space: Space, e: &Edges) -> Out<'a> {
        let length = space.height.map_or(self.high, |h| (h - e.margin_v()).max(0.0));
        let free = Space { shrink: true, alone: true, ..Space::new(length, Some(space.width)) };
        let out = self.layout(inner, Space { forced_w: space.forced_h, forced_h: space.forced_w, ..free });
        let (w, h) = (out.frag.h, out.frag.w);
        let frag = if way == Way::RightFlipped { flipped(&out.frag) } else { out.frag };
        let m = if way == Way::Left { [0.0, -1.0, 1.0, 0.0, 0.0, h] } else { [0.0, 1.0, -1.0, 0.0, w, 0.0] };
        let mut s = ComputedStyle::clone(&frag.style);
        s.transform = Some(Arc::new(effects::Transform::fixed(m)));
        let frag = Fragment { style: Arc::new(s), ..Fragment::clone(&frag) };
        let kids = vec![Child { x: 0.0, y: 0.0, frag: Arc::new(frag) }];
        Out {
            frag: Arc::new(Fragment::new(b.node, &b.style, w, h, FragmentKind::Box, kids)),
            top: Margin::new(e.margin[0]),
            bottom: Margin::new(e.margin[2]),
            through: false,
            first_baseline: None,
            last_baseline: None,
            notes: (0.0, 0.0),
            pending: Vec::new(),
        }
    }

    /// Boxes in a drawing, which move and grow with it.
    fn island(&self, b: &'a BoxNode, i: &crate::svg::Island, at: (f32, f32), (w, h): (f32, f32)) -> Child {
        let space =
            Space { forced_w: Some(i.size.0), forced_h: Some(i.size.1), ..Space::new(i.size.0, Some(i.size.1)) };
        let inner = self.layout(b, space);
        let k = (w / i.view.0).min(h / i.view.1);
        let room = ((w - i.view.0 * k) / 2.0, (h - i.view.1 * k) / 2.0);
        let t = i.place.post_scale(k, k).post_translate(room.0, room.1);
        let mut s = ComputedStyle::initial().child();
        s.transform = Some(Arc::new(effects::Transform::fixed([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty])));
        let kids = vec![Child { x: 0.0, y: 0.0, frag: inner.frag }];
        let frag = Fragment::new(b.node, &Arc::new(s), i.size.0, i.size.1, FragmentKind::Box, kids);
        Child { x: at.0, y: at.1, frag: Arc::new(frag) }
    }

    /// How the width of a box and its height depend on each other.
    fn shape(&self, b: &BoxNode, e: &Edges) -> Option<Shape> {
        let edges = (e.horizontal(), e.vertical());
        let own = match &b.kind {
            // The page in a frame takes any shape.
            BoxKind::Image { natural: (w, h), .. } if *w > 0.0 && *h > 0.0 && !b.is_frame() => Some(w / h),
            _ => None,
        };
        match (b.style.aspect_ratio, own) {
            (Some(r), own) if !r.natural || own.is_none() => {
                let around = if b.style.border_box && !r.natural { (0.0, 0.0) } else { edges };
                Some(Shape { ratio: r.w / r.h, around })
            }
            (_, own) => own.map(|ratio| Shape { ratio, around: edges }),
        }
    }

    /// The width of a border box that would be `width` wide, if it has a shape
    /// and its height is known, or at least its limits. `s` is its style.
    fn width_by_shape(
        &self,
        b: &'a BoxNode,
        s: &ComputedStyle,
        width: f32,
        height: Option<f32>,
        base: Option<f32>,
        e: &Edges,
    ) -> f32 {
        if matches!(b.kind, BoxKind::Image { .. }) {
            return width;
        }
        let Some(r) = self.shape(b, e) else { return width };
        match height {
            // What is inside has room, unless the page says something else.
            Some(h) if s.min_width.is_auto() && !s.moves => r.width(h).max(self.intrinsic(b).0 - e.margin_h()),
            Some(h) => r.width(h),
            None => {
                let (low, high) = self.limits_h(s, base, e);
                width.min(r.width(high)).max(if low > e.vertical() { r.width(low) } else { 0.0 })
            }
        }
    }

    /// Border box of something with a natural size. Without `space` nothing is
    /// known about what is around it.
    fn replaced_size(&self, b: &'a BoxNode, natural: (f32, f32), space: Option<Space>, e: &Edges) -> (f32, f32) {
        let s = &b.style;
        let shape = self.shape(b, e);
        let alone = Space::new(0.0, self.around.get());
        let part = |v: &Size| matches!(v, Size::Len(l) if l.has_percent()) && space.is_none();
        let (known, space) = (space.is_some(), space.unwrap_or(alone));
        let (mut x, y) = (self.limits(b, space.width, e), self.limits_h(s, space.height, e));
        if part(&s.max_width) {
            x.1 = f32::INFINITY;
        }
        let within = |v: f32, (min, max): (f32, f32)| v.min(max).max(min);
        let wide = matches!(s.width, Size::Len(_)) && !part(&s.width) || known;
        let own = || if wide { self.specified_width(b, space.width, e) } else { None };
        let w = || own().map(|w| within(w, x));
        let w = space.forced_w.or_else(w);
        let h = space.forced_h.or_else(|| self.specified_height(s, space.height, e).map(|h| within(h, y)));
        let edges = (e.horizontal(), e.vertical());
        let (nw, nh) = (natural.0 + edges.0, natural.1 + edges.1);
        match (w, h, shape) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, within(r.height(w), y)),
            (None, Some(h), Some(r)) => (within(r.width(h), x), h),
            (w, h, None) => (w.unwrap_or_else(|| within(nw, x)), h.unwrap_or_else(|| within(nh, y))),
            (None, None, Some(r)) => {
                let nh = if natural.0 > 0.0 { r.height(nw) } else { nh };
                // As in the table of CSS 2.
                let ((x0, x1), (y0, y1)) = (x, y);
                match (nw < x0, nw > x1, nh < y0, nh > y1) {
                    (_, true, _, true) if r.height(x1) <= y1 => (x1, r.height(x1).max(y0)),
                    (_, true, _, true) => (r.width(y1).max(x0), y1),
                    (true, _, true, _) if r.height(x0) >= y0 => (x0, r.height(x0).min(y1)),
                    (true, _, true, _) => (r.width(y0).min(x1), y0),
                    (true, _, _, true) => (x0, y1),
                    (_, true, true, _) => (x1, y0),
                    (_, true, ..) => (x1, r.height(x1).max(y0)),
                    (true, ..) => (x0, r.height(x0).min(y1)),
                    (.., true) => (r.width(y1).max(x0), y1),
                    (_, _, true, _) => (r.width(y0).min(x1), y0),
                    _ => (nw, nh),
                }
            }
        }
    }

    /// Images and other content with a natural size.
    fn replaced(&self, b: &'a BoxNode, natural: (f32, f32), space: Space, e: &Edges) -> Out<'a> {
        let s = &b.style;
        let (w, h) = self.replaced_size(b, natural, Some(space), e);
        let (cw, ch) = ((w - e.horizontal()).max(0.0), (h - e.vertical()).max(0.0));
        let kind = match &b.kind {
            BoxKind::Image { data: Some(i), .. } => FragmentKind::Image(i.clone(), [e.left(), e.top(), cw, ch]),
            _ => FragmentKind::Box,
        };
        let islands = b.islands.iter().flat_map(|l| l.iter());
        let islands = islands.map(|(inner, i)| self.island(inner, i, (e.left(), e.top()), (cw, ch))).collect();
        let frag = Fragment::new(b.node, s, cw + e.horizontal(), ch + e.vertical(), kind, islands);
        Out {
            frag: Arc::new(frag),
            top: Margin::new(e.margin[0]),
            bottom: Margin::new(e.margin[2]),
            through: false,
            first_baseline: None,
            last_baseline: b.center_content.then_some(ch + e.vertical()),
            notes: (0.0, 0.0),
            pending: Vec::new(),
        }
    }

    /// The note of a ruby lies right above or below the letters. It takes no
    /// room, but keeps away from other lines, see `Out::notes`.
    fn place_note(&self, s: &ComputedStyle, inner: &mut Inner) {
        let under = match s.words.get(Rule::Spread) {
            "over" => false,
            "under" => true,
            _ => return,
        };
        let [a, b] = &mut inner.children[..] else { return };
        let (note, base) = if under { (b, a) } else { (a, b) };
        let Some(last) = inner.last_baseline.or(inner.first_baseline) else { return };
        // Only as much as the size of the letters says, without what fonts add.
        let ems = |m: &crate::text::Metrics, size: f32| {
            let k = size / (m.ascent + m.descent).max(0.01);
            (m.ascent * k, m.descent * k)
        };
        let (m, n) = (self.text.metrics(s), self.text.metrics(&note.frag.style));
        let (own, small) = (ems(&m, s.font_size), ems(&n, note.frag.style.font_size));
        let baseline = if under { inner.first_baseline.unwrap_or(last) } else { last - base.y };
        base.y = 0.0;
        inner.height = base.frag.h;
        (inner.first_baseline, inner.last_baseline) = (Some(baseline), Some(baseline));
        let h = note.frag.h;
        if under {
            note.y = baseline + own.1;
            inner.notes = (0.0, own.1 + h - (n.descent - small.1));
        } else {
            note.y = baseline - own.0 - h;
            inner.notes = (own.0 + h - (n.ascent - small.0), 0.0);
        }
    }

    /// `text-box-trim`: takes away what is above the first line and below the
    /// last one of a block, up to the edges of its letters.
    fn trim_lines(&self, s: &ComputedStyle, b: &BoxNode, inner: &mut Inner) {
        let trim = s.words.get(Rule::BoxTrim);
        if trim == "none" || !matches!(b.kind, BoxKind::Block(_) | BoxKind::Inline(_)) {
            return;
        }
        let m = self.text.metrics(s);
        let (over, under) = s.words.get(Rule::BoxEdge).split_once(' ').unwrap_or(("text", "text"));
        let over = match over {
            "cap" => m.cap_height,
            "ex" => m.x_height,
            _ => m.ascent,
        };
        let under = if under == "alphabetic" { 0.0 } else { m.descent };
        if trim != "trim-start"
            && let Some(last) = inner.last_baseline
        {
            inner.height = last + under;
        }
        if trim != "trim-end"
            && let Some(first) = inner.first_baseline
        {
            let up = first - over;
            inner.height -= up;
            inner.children.iter_mut().for_each(|c| c.y -= up);
            inner.pending.iter_mut().for_each(|p| p.y -= up);
            inner.first_baseline = Some(over);
            inner.last_baseline = inner.last_baseline.map(|v| v - up);
        }
        inner.height = inner.height.max(0.0);
    }

    /// Lays out an absolutely positioned box in a padding box of `w` × `h`.
    fn place_out_of_flow(&self, p: Pending<'a>, w: f32, h: f32) -> (Child, Vec<Pending<'a>>) {
        let s = &p.b.style;
        let e = Edges::new(s, w);
        let [top, right, bottom, left] = [h, w, h, w].map(Some);
        let top = s.inset[0].resolve(top);
        let right = s.inset[1].resolve(right);
        let bottom = s.inset[2].resolve(bottom);
        let left = s.inset[3].resolve(left);
        let replaced = matches!(p.b.kind, BoxKind::Image { .. });
        let mut space = Space { shrink: true, ..Space::new(w, Some(h)) };
        let tall = top.zip(bottom).map(|(t, b)| h - t - b - e.margin_v());
        let wide = left.zip(right).map(|(l, r)| w - l - r - e.margin_h());
        // With a shape the width comes from the height, if that is known.
        let shaped = self.shape(p.b, &e).is_some() && !replaced;
        let specified = self.specified_height(s, Some(h), &e);
        let filled =
            tall.filter(|_| s.height.is_auto() && !replaced && (!shaped || wide.is_none() && s.width.is_auto()));
        let height = specified.or(filled).map(|v| self.clamp_height(s, v, Some(h), &e));
        if filled.is_some() {
            space.forced_h = height;
        }
        if s.width.is_auto() && !replaced {
            let own = wide.unwrap_or_else(|| {
                let room = w - left.or(right).unwrap_or(p.x.clamp(0.0, w));
                self.fit_content(p.b, room, &e)
            });
            let own = self.width_by_shape(p.b, s, own, height, Some(h), &e);
            space.forced_w = Some(self.clamp_width(p.b, own, w, &e));
        }
        let out = self.layout(p.b, space);
        let (fw, fh) = (out.frag.w, out.frag.h);
        // `inset: 0; margin: auto` centres the box.
        let auto = |i: usize| s.margin[i].is_auto();
        let place =
            |start: Option<f32>, end: Option<f32>, total: f32, size: f32, a: usize, z: usize, fallback: f32| match (
                start, end,
            ) {
                (Some(s), Some(t)) => {
                    let free = total - s - t - size;
                    match (auto(a), auto(z)) {
                        (true, true) => s + (free / 2.0).max(0.0),
                        (true, false) => s + free - e.margin[z],
                        _ => s + e.margin[a],
                    }
                }
                (Some(s), None) => s + e.margin[a],
                (None, Some(t)) => total - t - size - e.margin[z],
                (None, None) => fallback + e.margin[a],
            };
        let x = place(left, right, w, fw, 3, 1, p.x);
        let y = place(top, bottom, h, fh, 0, 2, p.y);
        settle(p, out, (x, y))
    }

    /// Min-content and max-content width, including margins.
    fn intrinsic(&self, b: &'a BoxNode) -> (f32, f32) {
        let bits = self.around.get().filter(|_| b.follows_height).map_or(u32::MAX, f32::to_bits);
        let key = (b as *const BoxNode as usize, bits);
        if let Some(v) = self.intrinsic.borrow().get(&key) {
            return *v;
        }
        let kept_key = (b.node, b.style.display, key.1);
        let before = self.before.filter(|(_, stale)| b.own && b.marker.is_none() && !stale.contains(&b.node));
        let v = before.and_then(|(k, _)| k.intrinsic.get(&kept_key).copied());
        let v = v.unwrap_or_else(|| {
            // What is inside refers to this box.
            let around = self.around.get();
            let e = Edges::new(&b.style, 0.0);
            let h = self.specified_height(&b.style, around, &e);
            let h = h.map(|h| (self.clamp_height(&b.style, h, around, &e) - e.vertical()).max(0.0));
            if !matches!(b.kind, BoxKind::Image { .. }) {
                self.around.set(h.or(around.filter(|_| b.anonymous || b.thin)));
            }
            let v = self.intrinsic_uncached(b);
            self.around.set(around);
            v
        });
        if b.own {
            self.kept.borrow_mut().intrinsic.insert(kept_key, v);
        }
        self.intrinsic.borrow_mut().insert(key, v);
        v
    }

    fn intrinsic_uncached(&self, b: &'a BoxNode) -> (f32, f32) {
        let s = &b.style;
        // Percentages have no base here and count as zero.
        let e = Edges::new(s, 0.0);
        let extra = e.horizontal();
        if let BoxKind::Image { natural, .. } = &b.kind {
            let w = self.replaced_size(b, *natural, None, &e).0;
            // `100%` lets it shrink to nothing.
            let part = |v: &Size| matches!(v, Size::Len(l) if l.has_percent());
            let shrinks = part(&s.max_width) || part(&s.width);
            let least = if shrinks { self.limits(b, 0.0, &e).0 } else { w };
            return (least + e.margin_h(), w.max(least) + e.margin_h());
        }
        let fixed = |v: &Size| match v {
            Size::Len(l) if !l.has_percent() => Some(l.resolve(0.0) + if s.border_box { 0.0 } else { extra }),
            _ => None,
        };
        let (mut min, mut max) = match fixed(&s.width) {
            Some(w) => {
                let w = w.max(extra);
                if let BoxKind::Table(t) = &b.kind {
                    let c = self.table_intrinsic(b, t);
                    (w.max(c.0 + extra), w.max(c.0 + extra))
                } else {
                    (w, w)
                }
            }
            None => {
                let (min, max) = Ctx::columns_intrinsic(s, self.content_width(b));
                (min + extra, max + extra)
            }
        };
        if let Some(m) = fixed(&s.max_width) {
            (min, max) = (min.min(m), max.min(m));
        }
        if let Some(m) = fixed(&s.min_width) {
            (min, max) = (min.max(m), max.max(m));
        }
        (min + e.margin_h(), max.max(min) + e.margin_h())
    }

    /// Min-content and max-content width of the contents alone.
    fn content_width(&self, b: &'a BoxNode) -> (f32, f32) {
        let s = &b.style;
        // `100%` lets an image or a field shrink to nothing.
        let shrinks = |v: &Size| matches!(v, Size::Len(l) if l.has_percent());
        let can_shrink = shrinks(&s.max_width) || shrinks(&s.width);
        if let [Some(w), _] = s.own_size() {
            return (w, w);
        }
        if let Some(w) = b.natural {
            return (if can_shrink { 0.0 } else { w }, w);
        }
        match &b.kind {
            BoxKind::Block(children) => {
                let (mut min, mut max, mut floats) = (0.0f32, 0.0f32, 0.0f32);
                for c in children.iter().filter(|c| !c.style.is_out_of_flow()) {
                    let (lo, hi) = self.intrinsic(c);
                    min = min.max(lo);
                    // Floats like to sit side by side.
                    if c.style.float == Float::None {
                        floats = 0.0
                    } else {
                        floats += hi
                    }
                    max = max.max(hi).max(floats);
                }
                (min, max)
            }
            BoxKind::Inline(items) => self.inline_intrinsic(b, items),
            BoxKind::Math(m) => {
                let w = self.formula_width(b, m);
                (w, w)
            }
            BoxKind::Flex(items) => self.flex_intrinsic(b, items),
            BoxKind::Grid(items) => self.grid_intrinsic(b, items),
            BoxKind::Turned(..) => {
                let w = self.layout(b, Space { shrink: true, ..Space::new(0.0, None) }).frag.w;
                (w, w)
            }
            BoxKind::Table(t) => self.table_intrinsic(b, t),
            BoxKind::Image { .. } => {
                let e = Edges::new(s, 0.0);
                let of = self.intrinsic(b);
                let own = |v: f32| (v - e.margin_h() - e.horizontal()).max(0.0);
                (own(of.0), own(of.1))
            }
        }
    }

    /// List marker, hanging to the left of the first line.
    fn marker(&self, b: &'a BoxNode, text: &str, x: f32, y: f32, baseline: Option<f32>) -> Child {
        let mut style = b.marker_style();
        let m = self.text.metrics(&style);
        let baseline = baseline.unwrap_or(y + m.ascent);
        if let Some(i) = &b.bullet {
            let (w, h) = (i.width as f32 * style.zoom, i.height as f32 * style.zoom);
            let kind = FragmentKind::Image(i.clone(), [0.0, 0.0, w, h]);
            let frag = Fragment::new(b.node, &Arc::new(style), w, h, kind, Vec::new());
            return Child { x: x - w - 7.0, y: baseline - h, frag: Arc::new(frag) };
        }
        if text.is_empty() {
            // Same proportions as in Chromium, which counts in whole numbers.
            let ascent = m.ascent.round() as i32;
            let offset = ascent * 2 / 3;
            let size = ((offset + 1) / 2) as f32;
            let color = Some(style.color);
            match style.list_style {
                ListStyle::Circle => {
                    style.border_width = [1.0; 4];
                    style.border_style = [BorderStyle::Solid; 4];
                }
                _ => style.background = color,
            }
            if style.list_style != ListStyle::Square {
                style.radius = [const { Lp::Linear { px: 0.0, pct: 50.0 } }; 4];
            }
            let frag = Fragment::new(b.node, &Arc::new(style), size, size, FragmentKind::Box, Vec::new());
            let top = baseline - (ascent - 3 * (ascent - offset) / 2) as f32;
            return Child { x: x - (offset + 8) as f32, y: top, frag: Arc::new(frag) };
        }
        // In right-to-left lists the number comes first from the right.
        let parts = match text.strip_suffix(".\u{A0}").filter(|_| b.style.rtl) {
            Some(number) => vec!["\u{A0}", ".", number],
            None => vec![text],
        };
        let mut w = 0.0;
        let mut words = Vec::new();
        for part in parts {
            let shaped = self.text.shape(part, &style);
            let width = shaped.width;
            words.push((w, shaped));
            w += width;
        }
        words.reverse(); // reading order, for copying
        let kind = FragmentKind::Text { words: words.into(), baseline: m.ascent };
        let frag = Fragment::new(b.node, &Arc::new(style), w, m.ascent + m.descent, kind, Vec::new());
        Child { x: x - w, y: baseline - m.ascent, frag: Arc::new(frag) }
    }
}

#[cfg(test)]
mod tests;
