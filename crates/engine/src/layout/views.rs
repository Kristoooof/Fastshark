//! While a page turns into another one, it is shown as pictures of its parts:
//! how each was before, and how it is now. These are no real pictures but
//! pieces of the finished layouts, so they stay sharp in any size and what is
//! new can go on changing.

use super::{Child, Fragment, FragmentKind, Layout, Order, Scrolls, left_of};
use crate::css::effects::{self, Matrix, Transform};
use crate::css::property::{Overflow, Position};
use crate::dom::NodeId;
use crate::fast::{HashMap, HashSet};
use crate::image::ImageData;
use crate::paint::{self, Rect};
use crate::style::ComputedStyle;
use std::sync::{Arc, OnceLock};

/// Stands for elements that are not there any more, or not here.
const NOBODY: NodeId = NodeId(u32::MAX);

/// Holds the place of a piece until it is put there.
pub fn holder() -> &'static Arc<ImageData> {
    static HOLDER: OnceLock<Arc<ImageData>> = OnceLock::new();
    HOLDER.get_or_init(|| Arc::new(ImageData::live(1, 1)))
}

/// A part of the page as it looks at one moment.
#[derive(Clone, Debug)]
pub struct Shot {
    frag: Arc<Fragment>,
    w: f32,
    h: f32,
}

/// An element that will be shown on its own.
pub struct Found {
    pub node: NodeId,
    /// From its corner to the corner of the visible area.
    pub matrix: Matrix,
    pub w: f32,
    pub h: f32,
    frag: Arc<Fragment>,
    /// Decides who is on top.
    path: Vec<(i32, u32)>,
}

/// Those who are shown on their own, and all above them.
#[derive(Clone, Debug, Default)]
pub struct Apart {
    pub nodes: HashSet<NodeId>,
    pub above: HashSet<NodeId>,
}

impl Apart {
    fn is_near(&self, f: &Fragment) -> bool {
        matches!(f.kind, FragmentKind::Anonymous) || self.above.contains(&f.node)
    }
}

struct Search<'a> {
    apart: &'a Apart,
    scrolls: &'a Scrolls,
    count: u32,
    path: Vec<(i32, u32)>,
    out: Vec<Found>,
}

impl Search<'_> {
    fn look(&mut self, f: &Arc<Fragment>, at: (f32, f32), m: Matrix, port: (f32, f32)) {
        let is_box = f.is_box();
        let is_own = is_box && self.apart.nodes.contains(&f.node);
        if !is_own && !self.apart.is_near(f) {
            return;
        }
        let m = match f.matrix().filter(|_| is_box) {
            Some(own) => {
                let (to, back) = (effects::shift(at.0, at.1), effects::shift(-at.0, -at.1));
                effects::multiply(m, effects::multiply(to, effects::multiply(own, back)))
            }
            None => m,
        };
        self.count += 1;
        let is_context = is_box && paint::is_context(f);
        if is_context {
            self.path.push((f.over.unwrap_or(f.z()), self.count));
        }
        // The pieces of a broken line are no whole.
        if is_own && !f.covers && !self.out.iter().any(|o| o.node == f.node) {
            let matrix = effects::multiply(m, effects::shift(at.0, at.1));
            let (path, frag) = (self.path.clone(), f.clone());
            self.out.push(Found { node: f.node, matrix, w: f.w, h: f.h, frag, path });
        }
        let port = if f.style.moves && is_box { (at.1, at.1 + f.h) } else { port };
        for c in &f.children {
            self.look(&c.frag, f.place(c, at, 1.0, port, self.scrolls), m, port);
        }
        if is_context {
            self.path.pop();
        }
    }
}

/// Without the parts that are shown on their own, and with everything where it
/// is now, wherever the page is scrolled to later.
struct Still<'a> {
    apart: &'a Apart,
    scrolls: &'a Scrolls,
}

impl Still<'_> {
    /// `at` is its place, `port` where the boxes around it can be seen.
    fn of(&self, f: &Arc<Fragment>, at: (f32, f32), port: (f32, f32), is_first: bool) -> Arc<Fragment> {
        if !is_first && f.is_box() && self.apart.nodes.contains(&f.node) {
            let kind = FragmentKind::Anonymous;
            return Arc::new(Fragment::flat(NOBODY, ComputedStyle::initial(), 0.0, 0.0, kind, Vec::new()));
        }
        let moves = f.style.moves && f.is_box();
        if !f.sticks && (self.scrolls.is_empty() || !has_scrolled(f, self.scrolls)) && !self.apart.is_near(f) {
            return f.clone();
        }
        let port = if moves { (at.1, at.1 + f.h) } else { port };
        let mut is_same = !(moves && self.scrolls.contains_key(&f.node));
        let mut children = Vec::with_capacity(f.children.len());
        for c in &f.children {
            let (x, y) = f.place(c, at, 1.0, port, self.scrolls);
            let mut frag = self.of(&c.frag, (x, y), port, false);
            if frag.style.position == Position::Sticky && frag.is_box() {
                let mut s = ComputedStyle::clone(&frag.style);
                (s.position, s.z_index) = (Position::Relative, Some(frag.z()));
                let children = frag.children.clone();
                frag = Arc::new(Fragment { style: Arc::new(s), ..frag.with_children(children) });
            }
            is_same &= Arc::ptr_eq(&frag, &c.frag);
            children.push(Child { x: x - at.0, y: y - at.1, frag });
        }
        if is_same {
            return f.clone();
        }
        // Nobody can scroll it any more.
        let node = if moves { NOBODY } else { f.node };
        Arc::new(Fragment { node, covers: f.covers, ..f.with_children(children) })
    }
}

/// Whether something in there is not where it was at first.
fn has_scrolled(f: &Fragment, scrolls: &Scrolls) -> bool {
    f.style.moves && f.is_box() && scrolls.contains_key(&f.node)
        || f.children.iter().any(|c| has_scrolled(&c.frag, scrolls))
}

/// A box of the browser's own.
fn plain(change: impl FnOnce(&mut ComputedStyle)) -> Arc<ComputedStyle> {
    let mut s = ComputedStyle::clone(ComputedStyle::initial());
    s.layer = Some(0);
    change(&mut s);
    Arc::new(s)
}

fn boxed(style: &Arc<ComputedStyle>, (w, h): (f32, f32), children: Vec<Child>) -> Arc<Fragment> {
    Arc::new(Fragment::new(NOBODY, style, w, h, FragmentKind::Box, children))
}

impl Found {
    /// Its own place does not count: that is what the box around it has.
    fn shot(&self, still: &Still) -> Shot {
        let whole = still.of(&self.frag, (0.0, 0.0), (f32::MIN, f32::MAX), true);
        let mut s = ComputedStyle::clone(&whole.style);
        (s.transform, s.position, s.layer) = (None, Position::Static, Some(0));
        let made = Fragment { style: Arc::new(s), node: whole.node, ..whole.with_children(whole.children.clone()) };
        Shot { frag: Arc::new(Fragment { fade: 1.0, over: None, lasts: true, ..made }), w: self.w, h: self.h }
    }
}

/// The pieces as they are now, and what they were made of.
#[derive(Debug)]
pub struct Made {
    root: Arc<Fragment>,
    fixed: Vec<Child>,
    scroll: f32,
    scrolls: Scrolls,
    shots: HashMap<Arc<str>, Shot>,
}

/// What is shown instead of the page.
#[derive(Debug, Default)]
pub struct Stage {
    /// The element with everything in it.
    pub top: Option<NodeId>,
    /// The document itself is one of the parts.
    pub whole: bool,
    pub old: HashMap<Arc<str>, Shot>,
    /// Those that are there now, by name.
    pub now: Vec<(Arc<str>, NodeId)>,
    pub apart: Apart,
    /// Which element shows which part, and whether as it is now.
    pub places: HashMap<NodeId, (Arc<str>, bool)>,
    pub made: Option<Made>,
}

impl Layout {
    /// The parts in the order in which they lie above each other.
    pub fn parts(&self, apart: &Apart, scroll: f32, scrolls: &Scrolls) -> Vec<Found> {
        let mut s = Search { apart, scrolls, count: 0, path: Vec::new(), out: Vec::new() };
        let port = (0.0, self.viewport.height);
        let flat = effects::shift(0.0, 0.0);
        s.look(&self.root, (left_of(scrolls), -scroll), flat, port);
        for c in &self.fixed {
            s.look(&c.frag, (c.x, c.y), flat, port);
        }
        let mut out = s.out;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Pieces of these parts, and one of all the rest.
    pub fn shots(&self, found: &[Found], stage: &Stage, scroll: f32, scrolls: &Scrolls) -> Vec<Shot> {
        let still = Still { apart: &stage.apart, scrolls };
        found.iter().map(|f| f.shot(&still)).chain([self.whole(&still, stage.top, scroll)]).collect()
    }

    /// The visible area.
    fn whole(&self, still: &Still, top: Option<NodeId>, scroll: f32) -> Shot {
        let (w, h) = (self.viewport.width, self.viewport.height);
        let (left, up) = (left_of(still.scrolls), -scroll);
        let port = (0.0, h);
        let mut all = Vec::new();
        if let Some((_, s)) = self.canvas.as_ref().filter(|(_, s)| s.layers.is_some()) {
            let size = (self.root.w.max(self.width), self.height.max(self.root.h));
            let style = plain(|n| (n.layers, n.layer) = (s.layers.clone(), Some(i32::MIN)));
            all.push(Child { x: left, y: up, frag: boxed(&style, size, Vec::new()) });
        }
        all.push(Child { x: left, y: up, frag: still.of(&self.root, (left, up), port, false) });
        for (c, _) in self.fixed_in_order() {
            if Some(c.frag.node) != top {
                all.push(Child { x: c.x, y: c.y, frag: still.of(&c.frag, (c.x, c.y), port, false) });
            }
        }
        let style =
            plain(|s| (s.background, s.clip, s.overflow) = (Some(self.background), true, [Overflow::Hidden; 2]));
        let whole = Fragment::new(NOBODY, &style, w, h, FragmentKind::Box, all);
        Shot { frag: Arc::new(Fragment { lasts: true, ..whole }), w, h }
    }

    /// Makes the pieces anew if anything in them may be different.
    fn renew(&self, stage: &mut Stage, scroll: f32, scrolls: &Scrolls) {
        let fixed = || self.fixed.iter().filter(|c| Some(c.frag.node) != stage.top);
        let is_same = |m: &Made| {
            let same = |(a, b): (&Child, &Child)| Arc::ptr_eq(&a.frag, &b.frag) && (a.x, a.y) == (b.x, b.y);
            Arc::ptr_eq(&m.root, &self.root)
                && m.fixed.len() == fixed().count()
                && m.fixed.iter().zip(fixed()).all(same)
                && m.scroll == scroll
                && m.scrolls == *scrolls
        };
        if stage.made.as_ref().is_some_and(is_same) {
            return;
        }
        let found = self.parts(&stage.apart, scroll, scrolls);
        let all = self.shots(&found, stage, scroll, scrolls);
        let mut shots = HashMap::default();
        for (name, node) in &stage.now {
            // The document is not among the others.
            let is_whole = stage.whole && !stage.apart.nodes.contains(node);
            let i = found.iter().position(|f| f.node == *node).or(is_whole.then_some(found.len()));
            shots.extend(i.map(|i| (name.clone(), all[i].clone())));
        }
        let fixed = fixed().cloned().collect();
        stage.made = Some(Made { root: self.root.clone(), fixed, scroll, scrolls: scrolls.clone(), shots });
    }

    /// The same page as it is shown during the change.
    pub fn staged(&self, stage: &mut Stage, scroll: f32, scrolls: &Scrolls) -> Option<Layout> {
        let top = self.fixed.iter().find(|c| Some(c.frag.node) == stage.top)?;
        self.renew(stage, scroll, scrolls);
        let frag = Fill { stage }.fragment(&top.frag).unwrap_or_else(|| top.frag.clone());
        let mut frag = frag;
        if let Some(f) = Arc::get_mut(&mut frag) {
            f.over = Some(i32::MAX);
        }
        let own = Child { x: top.x, y: top.y, frag };
        let (root, fixed) = if stage.whole {
            let empty = Fragment::flat(
                self.root.node,
                &self.root.style,
                self.root.w,
                self.root.h,
                FragmentKind::Anonymous,
                Vec::new(),
            );
            (Arc::new(empty), vec![own])
        } else {
            let others = self.fixed.iter().filter(|c| c.frag.node != top.frag.node);
            let still = Still { apart: &stage.apart, scrolls };
            let port = (0.0, self.viewport.height);
            let others = others.map(|c| Child { frag: still.of(&c.frag, (c.x, c.y), port, false), ..c.clone() });
            let at = (left_of(scrolls), -scroll);
            (still.of(&self.root, at, port, false), others.chain([own]).collect())
        };
        let place = |c: &Child| self.order.nodes.get(c.frag.node.0 as usize).copied().unwrap_or(u32::MAX);
        let order = Order {
            nodes: self.order.nodes.clone(),
            over: if stage.whole { Vec::new() } else { self.order.over.clone() },
            fixed: fixed.iter().map(place).collect(),
        };
        Some(Layout {
            root,
            fixed,
            order: Arc::new(order),
            canvas: self.canvas.clone(),
            images: self.images.clone(),
            fonts: self.fonts.clone(),
            lit: self.lit.clone(),
            follows: self.follows.clone(),
            ..*self
        })
    }

    /// Whether the mouse only finds the document itself.
    pub fn is_veiled(&self, stage: &Stage) -> bool {
        self.fixed.iter().any(|c| Some(c.frag.node) == stage.top && !c.frag.style.untouchable)
    }
}

struct Fill<'a> {
    stage: &'a Stage,
}

impl Fill<'_> {
    /// Puts the pieces where they belong. `None` if there are none in here.
    fn fragment(&self, f: &Arc<Fragment>) -> Option<Arc<Fragment>> {
        if let FragmentKind::Image(data, area) = &f.kind
            && Arc::ptr_eq(data, holder())
        {
            let shot = self.stage.places.get(&f.node).and_then(|(name, is_now)| match is_now {
                true => self.stage.made.as_ref()?.shots.get(name),
                false => self.stage.old.get(name),
            });
            let child = shot.and_then(|s| s.fitted(&f.style, *area));
            let made = Fragment::new(f.node, &f.style, f.w, f.h, FragmentKind::Box, child.into_iter().collect());
            return Some(Arc::new(Fragment { fade: f.fade, over: f.over, ..made }));
        }
        let mut children: Option<Vec<Child>> = None;
        for (i, c) in f.children.iter().enumerate() {
            if let Some(frag) = self.fragment(&c.frag) {
                children.get_or_insert_with(|| f.children.clone())[i].frag = frag;
            }
        }
        children.map(|c| Arc::new(f.with_children(c)))
    }
}

impl Shot {
    /// In a box with this style, as large as that wants.
    fn fitted(&self, style: &ComputedStyle, [x, y, w, h]: [f32; 4]) -> Option<Child> {
        // Finer than a pixel.
        const FINE: f32 = 64.0;
        let px = |v: f32| (v * FINE).round().clamp(-1e9, 1e9) as i32;
        let r = Rect { x0: px(x), y0: px(y), x1: px(x + w), y1: px(y + h) };
        let t = paint::fit_object(style, (self.w, self.h), r, FINE);
        let (kx, ky) = ((t.x1 - t.x0) as f32 / FINE / self.w, (t.y1 - t.y0) as f32 / FINE / self.h);
        if !(kx.is_finite() && ky.is_finite() && kx > 0.0 && ky > 0.0) {
            return None;
        }
        let at = (t.x0 as f32 / FINE, t.y0 as f32 / FINE);
        let near = |k: f32| (k - 1.0).abs() < 0.001;
        if near(kx) && near(ky) {
            return Some(Child { x: at.0, y: at.1, frag: self.frag.clone() });
        }
        let style = plain(|s| s.transform = Some(Arc::new(Transform::fixed([kx, 0.0, 0.0, ky, 0.0, 0.0]))));
        let inner = vec![Child { x: 0.0, y: 0.0, frag: self.frag.clone() }];
        Some(Child { x: at.0, y: at.1, frag: boxed(&style, (self.w, self.h), inner) })
    }
}
