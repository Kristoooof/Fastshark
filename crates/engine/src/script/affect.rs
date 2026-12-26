//! What a change of the document affects. Pages change something and ask for
//! the result all the time, so it matters that only that much is done again.

use super::World;
use crate::css::selector::{
    AROUND, BELOW, BESIDE, BESIDE_BELOW, Cause, Changed, SELF, all_names_of, feature, list_names, mark,
};
use crate::dom::NodeId;
use crate::fast::{HashMap, HashSet};

/// What the user can do to an element, for selectors.
const BY_USER: [(u8, &str); 6] =
    [(b':', "state"), (b'[', "checked"), (b'[', "selected"), (b'[', "value"), (b'[', "disabled"), (b'[', "open")];

impl World {
    /// Marks everything that selectors reach from here.
    fn reach(&mut self, id: NodeId, reach: u8, cause: Cause) {
        if reach & SELF != 0 {
            self.dirty.nodes.insert(id);
        }
        if reach & BELOW != 0 {
            self.look_below(id, cause);
        }
        if reach & (BESIDE | BESIDE_BELOW) != 0 {
            let doc = self.dom.doc.clone();
            for n in std::iter::successors(doc.next_element(id), |n| doc.next_element(*n)) {
                self.dirty.nodes.insert(n);
                if reach & BESIDE_BELOW != 0 {
                    self.look_below(n, cause);
                }
            }
        }
        if reach & AROUND != 0
            && let Cause::Feature(f) = cause
        {
            self.reach_around(&[id], Changed::Feature(f));
        }
    }

    fn look_below(&mut self, id: NodeId, cause: Cause) {
        let all = self.below.entry(id).or_default();
        if !all.contains(&cause) {
            all.push(cause);
        }
    }

    /// Finds those inside of elements that a change there may matter for.
    ///
    /// Often that is one of the first elements, with nearly the whole page
    /// inside. So nobody goes through all of that, but looks for the names in
    /// question first, and then whether such an element is in there.
    pub(super) fn settle_below(&mut self) {
        let all = std::mem::take(&mut self.below);
        if all.is_empty() {
            return;
        }
        let doc = self.dom.doc.clone();
        let mut wanted: HashMap<NodeId, HashSet<u64>> = HashMap::default();
        for (id, causes) in all.iter().filter(|(n, _)| (n.0 as usize) < doc.len() && doc.is_connected(**n)) {
            let mut names = HashSet::default();
            if causes.iter().all(|c| self.traits.subjects(*c, &mut names)) {
                wanted.insert(*id, names);
            } else {
                // It can be anyone.
                self.dirty.trees.insert(*id);
            }
        }
        let names: HashSet<u64> = wanted.values().flatten().copied().collect();
        let marks = names.iter().fold(0, |m, n| m | mark(*n));
        let up = |n: &NodeId| doc.parent(*n).or_else(|| doc.host(*n));
        let mut own = Vec::new();
        let (all_marks, all_names) = self.dom.names(list_names);
        for (i, _) in all_marks.iter().enumerate().filter(|(_, m)| **m & marks != 0) {
            own.clear();
            own.extend(all_names[i].iter().filter(|n| names.contains(n)));
            let is_meant = |n: NodeId| wanted.get(&n).is_some_and(|w| own.iter().any(|n| w.contains(n)));
            let id = NodeId(i as u32);
            if !own.is_empty() && std::iter::successors(up(&id), up).any(is_meant) {
                self.dirty.nodes.insert(id);
            }
        }
    }

    fn reach_around(&mut self, ids: &[NodeId], features: Changed) {
        for (n, r, cause) in self.traits.around(&self.dom.doc, ids, features) {
            self.reach(n, r & !AROUND, cause);
        }
    }

    fn feature_changed(&mut self, id: NodeId, kind: u8, name: &str) {
        let f = feature(kind, name);
        let reach = self.traits.of(f);
        if reach != 0 {
            self.reach(id, reach, Cause::Feature(f));
        }
    }

    /// The mouse or the focus has come here or left.
    pub(super) fn pointed(&mut self, id: NodeId) {
        // The rules of the browser itself only concern the element.
        self.dirty.nodes.insert(id);
        for (reach, cause) in self.traits.pointed(&self.dom.doc, id) {
            self.reach(id, reach, cause);
        }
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
        // What is inside looks at these without a selector.
        if matches!(name, "open" | "border" | "cellpadding" | "dir" | "lang") {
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
                    let mut all = Vec::new();
                    self.traits.placed(&doc, c, |reach, cause| all.push((reach, cause)));
                    all.into_iter().for_each(|(reach, cause)| self.reach(c, reach, cause));
                }
            }
        }
    }
}
