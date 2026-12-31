//! The tree as it is shown: hosts have the content of their shadow tree, and
//! slots have what was put into the host.

use crate::dom::{Document, NodeId};
use crate::fast::HashMap;

/// Which nodes lie in which slot. Empty for pages without shadow trees.
#[derive(Clone, Debug, Default)]
pub struct Flat {
    slots: HashMap<NodeId, Vec<NodeId>>,
    slot_of: HashMap<NodeId, NodeId>,
}

/// The slots of a shadow tree by name; only the first one of a name counts.
fn slots_in(doc: &Document, root: NodeId) -> HashMap<&str, NodeId> {
    let mut out = HashMap::default();
    for n in doc.descendants(root).filter(|n| doc.tag(*n) == Some("slot")) {
        out.entry(doc.attr(n, "name").unwrap_or_default()).or_insert(n);
    }
    out
}

/// The slot that shows this node, if its parent has a shadow tree.
pub fn slot_for(doc: &Document, id: NodeId) -> Option<NodeId> {
    let root = doc.shadow_root(doc.parent(id)?)?;
    let name = wanted_slot(doc, id)?;
    doc.descendants(root).find(|n| doc.tag(*n) == Some("slot") && doc.attr(*n, "name").unwrap_or_default() == name)
}

/// This node and all around it as it is shown: through slots and hosts.
pub fn outward(doc: &Document, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let slot = |n| if doc.has_shadows() { slot_for(doc, n) } else { None };
    std::iter::successors(Some(id), move |n| slot(*n).or_else(|| doc.upwards(*n).nth(1)))
}

fn wanted_slot(doc: &Document, id: NodeId) -> Option<&str> {
    let shown = doc.is_element(id) || doc.text(id).is_some();
    shown.then(|| doc.attr(id, "slot").unwrap_or_default())
}

/// What lies in a slot, without its own content.
pub fn assigned(doc: &Document, slot: NodeId) -> Vec<NodeId> {
    let Some(host) = doc.host(doc.top(slot)) else { return Vec::new() };
    doc.children(host).filter(|c| slot_for(doc, *c) == Some(slot)).collect()
}

impl Flat {
    pub fn new(doc: &Document) -> Flat {
        let mut f = Flat::default();
        for (host, root) in doc.shadows() {
            if doc.adds_to(host) {
                f.slots.insert(host, doc.children(host).chain(doc.children(root)).collect());
                continue;
            }
            let slots = slots_in(doc, root);
            if slots.is_empty() {
                continue;
            }
            for c in doc.children(host) {
                if let Some(slot) = wanted_slot(doc, c).and_then(|name| slots.get(name)) {
                    f.slots.entry(*slot).or_default().push(c);
                    f.slot_of.insert(c, *slot);
                }
            }
        }
        f
    }

    pub fn slot_of(&self, id: NodeId) -> Option<NodeId> {
        self.slot_of.get(&id).copied()
    }

    /// The node above, as shown. `None` also for what is not shown at all.
    pub fn parent(&self, doc: &Document, id: NodeId) -> Option<NodeId> {
        if !doc.has_shadows() {
            return doc.parent(id);
        }
        let p = doc.parent(id)?;
        if let Some(host) = doc.host(p) {
            return Some(host);
        }
        if doc.adds_to(p) {
            return Some(p);
        }
        if doc.shadow_root(p).is_some() {
            return self.slot_of(id);
        }
        // The own content of a slot only shows while nothing else is there.
        (!self.slots.contains_key(&p)).then_some(p)
    }

    pub fn children<'a>(&'a self, doc: &'a Document, id: NodeId) -> Children<'a> {
        if doc.has_shadows() {
            if let Some(all) = self.slots.get(&id) {
                return Children::Listed(all.iter());
            }
            if let Some(root) = doc.shadow_root(id) {
                return Children::Linked(doc, doc.first_child(root));
            }
        }
        Children::Linked(doc, doc.first_child(id))
    }

    /// Everything that may be shown, in the order it is shown.
    pub fn walk(&self, doc: &Document) -> Vec<NodeId> {
        if !doc.has_shadows() {
            return doc.descendants(Document::ROOT).collect();
        }
        let mut out = Vec::with_capacity(doc.len());
        let mut open = vec![self.children(doc, Document::ROOT)];
        while let Some(last) = open.last_mut() {
            match last.next() {
                // Scripts can build a tree in which a slot leads to itself.
                Some(n) if open.len() < 4096 => {
                    out.push(n);
                    open.push(self.children(doc, n));
                }
                Some(_) => {}
                None => drop(open.pop()),
            }
        }
        out
    }
}

pub enum Children<'a> {
    Linked(&'a Document, Option<NodeId>),
    Listed(std::slice::Iter<'a, NodeId>),
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        match self {
            Children::Linked(doc, at) => {
                let n = (*at)?;
                *at = doc.next(n);
                Some(n)
            }
            Children::Listed(l) => l.next().copied(),
        }
    }
}
