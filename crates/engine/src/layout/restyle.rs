//! Animations mostly change how something looks, not where it lies. Then only
//! the boxes themselves and those around them are made anew, without styles and
//! layout: a page may have to do this for every picture.

use super::boxes::blockify;
use super::{Child, Fragment, Layout, hides, room};
use crate::css::selector::Pseudo;
use crate::dom::{Document, NodeId};
use crate::fast::HashSet;
use crate::motion::Key;
use crate::style::{ComputedStyle, StyleTree};
use std::sync::Arc;

/// An element, or a pseudo-element of it, with its style before and after.
pub struct Change {
    pub key: Key,
    pub old: Arc<ComputedStyle>,
    pub new: Arc<ComputedStyle>,
}

struct Walk<'a> {
    changes: &'a [Change],
    styles: &'a StyleTree,
    above: HashSet<NodeId>,
    found: Vec<bool>,
}

impl Walk<'_> {
    /// `Err` if this is not the right way, and `None` if nothing changes.
    fn fragment(&mut self, f: &Arc<Fragment>) -> Result<Option<Arc<Fragment>>, ()> {
        let own = self.changes.iter().position(|c| Arc::ptr_eq(&c.old, &f.style));
        let is_near = own.is_some() || self.above.contains(&f.node);
        if !is_near {
            return Ok(None);
        }
        let mut own = own.map(|i| (i, self.changes[i].new.clone()));
        if own.is_none() && f.is_box() && !self.styles.is_one_of(f.node, &f.style) {
            // Its style was made from that of the element, mostly this way.
            let is_made = |c: &Change| c.key.0 == f.node && *blockify(&c.old) == *f.style;
            if let Some(i) = self.changes.iter().position(is_made) {
                own = Some((i, blockify(&self.changes[i].new)));
            } else if self.changes.iter().any(|c| c.key.0 == f.node) {
                return Err(());
            }
        }
        if let Some((i, _)) = own {
            let c = &self.changes[i];
            if f.leaks && (c.old.opacity, c.old.z()) != (c.new.opacity, c.new.z()) {
                return Err(());
            }
            self.found[i] |= f.is_box();
        }
        let children = self.children(&f.children)?;
        if own.is_none() && children.is_none() {
            return Ok(None);
        }
        let style = own.as_ref().map_or(&f.style, |o| &o.1);
        let children = children.unwrap_or_else(|| f.children.clone());
        let made = Fragment::new(f.node, style, f.w, f.h, f.kind.clone(), children);
        Ok(Some(Arc::new(Fragment {
            fade: f.fade,
            over: f.over,
            leaks: f.leaks,
            flow: f.flow,
            depth: f.depth.clone(),
            gap: f.gap.clone(),
            covers: f.covers,
            ..made
        })))
    }

    fn children(&mut self, all: &[Child]) -> Result<Option<Vec<Child>>, ()> {
        let mut out: Option<Vec<Child>> = None;
        for (i, c) in all.iter().enumerate() {
            if let Some(frag) = self.fragment(&c.frag)? {
                out.get_or_insert_with(|| all.to_vec())[i].frag = frag;
            }
        }
        Ok(out)
    }
}

impl Layout {
    /// The same layout with a few other styles, which may only differ as
    /// [`ComputedStyle::is_placed_like`] says. `None` if it has to be done
    /// from the start. `styles` still has the old ones.
    pub fn restyled(&self, doc: &Document, styles: &StyleTree, changes: &[Change]) -> Option<Layout> {
        let mut above: HashSet<NodeId> = HashSet::default();
        above.insert(Document::ROOT);
        for c in changes {
            if self.canvas.as_ref().is_some_and(|(n, _)| *n == c.key.0) {
                return None;
            }
            for up in std::iter::successors(Some(c.key.0), |n| styles.flat.parent(doc, *n)) {
                // What is in such a line has other styles than its elements.
                if styles.pseudo(up, Pseudo::FirstLine).is_some() {
                    return None;
                }
                if !above.insert(up) {
                    break;
                }
            }
        }
        let mut w = Walk { changes, styles, above, found: vec![false; changes.len()] };
        let root = w.fragment(&self.root).ok()?.unwrap_or_else(|| self.root.clone());
        let fixed = w.children(&self.fixed).ok()?.unwrap_or_else(|| self.fixed.clone());
        if w.found.contains(&false) {
            return None;
        }
        let (width, height) = root.content;
        Some(Layout {
            viewport: self.viewport,
            root,
            fixed,
            width,
            height,
            room: room(doc, styles, width, self.viewport),
            locked: hides(doc, styles, 1),
            background: self.background,
            selection: self.selection,
            canvas: self.canvas.clone(),
            images: self.images.clone(),
            fonts: self.fonts.clone(),
            lit: None,
            follows: self.follows.clone(),
            snaps: self.snaps,
            veil: self.veil,
            order: self.order.clone(),
        })
    }
}
