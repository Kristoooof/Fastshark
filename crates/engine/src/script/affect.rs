//! What a change of the document affects. Pages change something and ask for
//! the result all the time, so it matters that only that much is done again.

use super::World;
use crate::css::selector::{AROUND, BELOW, BESIDE, BESIDE_BELOW, Changed, SELF, all_names_of, feature};
use crate::dom::NodeId;
use crate::fast::HashSet;

/// What the user can do to an element, for selectors.
const BY_USER: [(u8, &str); 6] =
    [(b':', "state"), (b'[', "checked"), (b'[', "selected"), (b'[', "value"), (b'[', "disabled"), (b'[', "open")];

impl World {
    /// Marks everything that selectors reach from here.
    fn reach(&mut self, id: NodeId, reach: u8, feature: Option<u64>) {
        if reach & SELF != 0 {
            self.dirty.nodes.insert(id);
        }
        if reach & BELOW != 0 {
            self.dirty.trees.insert(id);
        }
        if reach & (BESIDE | BESIDE_BELOW) != 0 {
            let doc = &self.dom.doc;
            let after = std::iter::successors(doc.next_element(id), |n| doc.next_element(*n));
            let list = if reach & BESIDE_BELOW != 0 { &mut self.dirty.trees } else { &mut self.dirty.nodes };
            list.extend(after);
        }
        if reach & AROUND != 0
            && let Some(f) = feature
        {
            self.reach_around(&[id], Changed::Feature(f));
        }
    }

    fn reach_around(&mut self, ids: &[NodeId], features: Changed) {
        for (n, r) in self.traits.around(&self.dom.doc, ids, features) {
            self.reach(n, r & !AROUND, None);
        }
    }

    fn feature_changed(&mut self, id: NodeId, kind: u8, name: &str) {
        let f = feature(kind, name);
        let reach = self.traits.of(f);
        if reach != 0 {
            self.reach(id, reach, Some(f));
        }
    }

    /// The mouse or the focus has come here or left.
    pub(super) fn pointed(&mut self, id: NodeId) {
        // The rules of the browser itself only concern the element.
        let reach = self.traits.pointed(&self.dom.doc, id) | SELF;
        self.reach(id, reach, None);
        self.feature_changed(id, b':', "state");
    }

    /// `old` and `new` are the values of the attribute. Without a name it is
    /// something that the user did.
    pub(super) fn attribute_changed(&mut self, id: NodeId, name: Option<&str>, old: &str, new: &str) {
        let Some(name) = name else {
            self.touched.insert(id);
            self.dirty.nodes.insert(id);
            BY_USER.iter().for_each(|(kind, name)| self.feature_changed(id, *kind, name));
            return;
        };
        self.feature_changed(id, b'[', name);
        match name {
            "class" => {
                let (old, new): (Vec<&str>, Vec<&str>) =
                    (old.split_ascii_whitespace().collect(), new.split_ascii_whitespace().collect());
                let gone = old.iter().filter(|c| !new.contains(c));
                for c in gone.chain(new.iter().filter(|c| !old.contains(c))) {
                    self.feature_changed(id, b'.', c);
                }
                if self.doc().attr(id, "part").is_some() {
                    self.dirty.trees.insert(id);
                }
                return;
            }
            "id" => {
                self.feature_changed(id, b'#', old);
                self.feature_changed(id, b'#', new);
                self.touched.insert(id);
                return;
            }
            // With our name it is what `:fullscreen` and the like look at.
            n if n.starts_with("data-") && !n.starts_with("data-fastshark-") => return,
            n if n.starts_with("aria-") || n.starts_with("on") || matches!(n, "title" | "role") => return,
            "style" => {
                self.touched.insert(id);
                self.dirty.nodes.insert(id);
                return;
            }
            _ => {}
        }
        // Old attributes for the looks, form controls, pictures and so on.
        self.touched.insert(id);
        self.dirty.nodes.insert(id);
        let is_quiet = matches!(name, "alt" | "src" | "srcset" | "value" | "placeholder" | "href" | "tabindex");
        if !is_quiet {
            self.dirty.trees.insert(id);
        }
        if self.doc().has_shadows() {
            if name == "part" {
                self.dirty.trees.insert(id);
            }
            if name == "slot"
                && let Some(host) = self.doc().parent(id)
            {
                self.slots_changed(host);
            }
            if name == "name" && self.doc().tag(id) == Some("slot") {
                self.slot_moved(id);
            }
        }
    }

    /// Something was put into this node or taken out.
    pub(super) fn children_changed(&mut self, id: NodeId, new: &[NodeId]) {
        if self.doc().has_shadows() {
            self.slots_changed(id);
        }
        // Neighbours are looked at once, when everything is in its place.
        self.rearranged.insert(id);
        // The top of a shadow tree is not shown itself.
        let id = self.doc().host(id).unwrap_or(id);
        self.touched.insert(id);
        self.dirty.trees.extend(new);
        for n in new {
            self.names_came(*n);
            let inside = self.dom.doc.clone().deep(*n);
            inside.into_iter().for_each(|n| self.names_came(n));
        }
        if !new.is_empty() {
            self.dirty.moved = true;
        }
    }

    fn names_came(&mut self, id: NodeId) {
        if self.traits.has_anchors() {
            all_names_of(&self.dom.doc, id, |f| _ = self.came.insert(f));
        }
    }

    /// Nodes that are not in the document any more, with all inside of them.
    pub(super) fn nodes_gone(&mut self, all: impl IntoIterator<Item = NodeId>) {
        for n in all {
            self.names_came(n);
            self.dirty.gone.insert(n);
        }
        self.dirty.moved = true;
    }

    /// Finds what is affected by other neighbours.
    pub(super) fn settle_places(&mut self) {
        let all: HashSet<NodeId> = std::mem::take(&mut self.rearranged);
        let here = |n: &&NodeId| (n.0 as usize) < self.doc().len() && self.doc().is_connected(**n);
        let connected: Vec<NodeId> = all.iter().filter(here).copied().collect();
        let came = std::mem::take(&mut self.came);
        self.reach_around(&connected, Changed::Nodes(&came));
        for id in all {
            if (id.0 as usize) >= self.doc().len() || !self.doc().is_connected(id) {
                continue;
            }
            self.feature_changed(id, b':', "empty");
            // The direction of the text may depend on what it is.
            let doc = &self.dom.doc;
            let is_auto = |n: &NodeId| doc.tag(*n) == Some("bdi") || doc.attr(*n, "dir").is_some_and(|d| d == "auto");
            self.dirty.nodes.extend(doc.upwards(id).filter(is_auto));
            if self.traits.depends_on_place() {
                let doc = self.dom.doc.clone();
                for c in doc.children(id).filter(|c| doc.is_element(*c)) {
                    let reach = self.traits.placed(&doc, c);
                    if reach != 0 {
                        self.reach(c, reach, None);
                    }
                }
            }
        }
    }
}
