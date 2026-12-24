//! Compact, arena based DOM.
//!
//! All text and attribute values of a document live in one string buffer and
//! nodes refer to each other by 32 bit indices. A node is 40 bytes, repeated
//! strings (tag names, class lists) are stored once per document.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId(pub u32);

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Span {
    start: u32,
    len: u32,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Document,
    Element {
        name: Span,
        attrs: u32,
        attr_count: u16,
    },
    Text(Span),
    Comment(Span),
    /// Holds nodes that scripts move together.
    Fragment,
    /// Room for a new node; `next` leads to the next one.
    Free,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    parent: u32,
    prev: u32,
    next: u32,
    first: u32,
    last: u32,
    kind: Kind,
}

#[derive(Clone, Copy, Debug)]
struct Attr {
    name: Span,
    value: Span,
}

/// A document. Tabs showing the same bytes share one, until a script changes it.
#[derive(Clone, Debug)]
pub struct Document {
    strings: String,
    nodes: Vec<Node>,
    attrs: Vec<Attr>,
    pub quirks: bool,
    free: u32,
    /// Shadow trees by their host, and the other way round. Their top is a
    /// fragment without a parent, so nobody gets in by accident.
    shadows: BTreeMap<NodeId, NodeId>,
    hosts: BTreeMap<NodeId, NodeId>,
}

impl Document {
    pub const ROOT: NodeId = NodeId(0);

    fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    fn str(&self, s: Span) -> &str {
        &self.strings[s.start as usize..(s.start + s.len) as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        opt(self.node(id).parent)
    }
    pub fn next(&self, id: NodeId) -> Option<NodeId> {
        opt(self.node(id).next)
    }
    pub fn prev(&self, id: NodeId) -> Option<NodeId> {
        opt(self.node(id).prev)
    }
    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        opt(self.node(id).last)
    }
    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        opt(self.node(id).first)
    }

    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.first_child(id), |n| self.next(*n))
    }

    pub fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).filter(|p| self.is_element(*p))
    }
    pub fn prev_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.prev(id), |n| self.prev(*n)).find(|n| self.is_element(*n))
    }
    pub fn next_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.next(id), |n| self.next(*n)).find(|n| self.is_element(*n))
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.node(id).kind, Kind::Element { .. })
    }

    /// Lower-case tag name, or `None` for text and the document node.
    pub fn tag(&self, id: NodeId) -> Option<&str> {
        match self.node(id).kind {
            Kind::Element { name, .. } => Some(self.str(name)),
            _ => None,
        }
    }

    pub fn text(&self, id: NodeId) -> Option<&str> {
        match self.node(id).kind {
            Kind::Text(s) => Some(self.str(s)),
            _ => None,
        }
    }

    pub fn comment(&self, id: NodeId) -> Option<&str> {
        match self.node(id).kind {
            Kind::Comment(s) => Some(self.str(s)),
            _ => None,
        }
    }

    pub fn is_fragment(&self, id: NodeId) -> bool {
        matches!(self.node(id).kind, Kind::Fragment)
    }

    /// Whether `id` is `outer` or lies inside it.
    pub fn is_inside(&self, id: NodeId, outer: NodeId) -> bool {
        std::iter::successors(Some(id), |n| self.parent(*n)).any(|n| n == outer)
    }

    /// The topmost node above this one: the document, unless it is detached.
    pub fn top(&self, id: NodeId) -> NodeId {
        std::iter::successors(Some(id), |n| self.parent(*n)).last().unwrap_or(id)
    }

    pub fn has_shadows(&self) -> bool {
        !self.shadows.is_empty()
    }

    /// Hosts with the top of their shadow tree.
    pub fn shadows(&self) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
        self.shadows.iter().map(|(h, r)| (*h, *r))
    }

    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadows.get(&host).copied()
    }

    /// The element that a shadow tree belongs to, by the top of the tree.
    pub fn host(&self, root: NodeId) -> Option<NodeId> {
        self.hosts.get(&root).copied()
    }

    /// The parent, or the host above a shadow tree.
    pub fn up(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).or_else(|| self.host(id))
    }

    /// This node and all above it, through the hosts of shadow trees.
    pub fn upwards(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |n| self.up(*n))
    }

    pub fn is_connected(&self, id: NodeId) -> bool {
        self.upwards(id).any(|n| n == Self::ROOT)
    }

    /// All nodes inside, with those in shadow trees.
    pub fn deep(&self, id: NodeId) -> Vec<NodeId> {
        if !self.has_shadows() {
            return self.descendants(id).collect();
        }
        let mut out = Vec::new();
        let mut open = vec![id];
        while let Some(n) = open.pop() {
            if n != id {
                out.push(n);
            }
            let at = open.len();
            open.extend(self.shadow_root(n));
            open.extend(self.children(n));
            open[at..].reverse();
        }
        out
    }

    pub fn by_id(&self, id: &str) -> Option<NodeId> {
        self.descendants(Self::ROOT).find(|n| self.attr(*n, "id") == Some(id))
    }

    pub fn attrs(&self, id: NodeId) -> impl Iterator<Item = (&str, &str)> + '_ {
        let range = match self.node(id).kind {
            Kind::Element { attrs, attr_count, .. } => attrs as usize..attrs as usize + attr_count as usize,
            _ => 0..0,
        };
        self.attrs[range].iter().map(|a| (self.str(a.name), self.str(a.value)))
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.attrs(id).find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// All nodes in tree order.
    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut cur = self.first_child(id);
        std::iter::from_fn(move || {
            let n = cur?;
            cur = self.first_child(n).or_else(|| {
                let mut m = n;
                loop {
                    if let Some(s) = self.next(m) {
                        return Some(s);
                    }
                    m = self.parent(m)?;
                    if m == id {
                        return None;
                    }
                }
            });
            Some(n)
        })
    }

    pub fn text_content(&self, id: NodeId) -> String {
        self.descendants(id).filter_map(|n| self.text(n)).collect()
    }

    pub fn find(&self, tag: &str) -> Option<NodeId> {
        self.descendants(Self::ROOT).find(|n| self.tag(*n) == Some(tag))
    }

    pub fn title(&self) -> Option<String> {
        // <title> inside an inline <svg> is a tooltip, not the page title.
        let id = self.descendants(Self::ROOT).find(|n| {
            self.tag(*n) == Some("title") && self.parent_element(*n).and_then(|p| self.tag(p)) != Some("svg")
        })?;
        let t = self.text_content(id).split_whitespace().collect::<Vec<_>>().join(" ");
        (!t.is_empty()).then_some(t)
    }

    /// The nearest ancestor (or the node itself) with the given tag.
    pub fn closest(&self, id: NodeId, tag: &str) -> Option<NodeId> {
        std::iter::successors(Some(id), |n| self.parent(*n)).find(|n| self.tag(*n) == Some(tag))
    }

    pub fn memory(&self) -> usize {
        self.strings.capacity() + self.nodes.capacity() * size_of::<Node>() + self.attrs.capacity() * size_of::<Attr>()
    }
}

fn opt(v: u32) -> Option<NodeId> {
    (v != NONE).then_some(NodeId(v))
}

/// Mutable side of the DOM, for the parser and for scripts. Whoever else holds
/// the document keeps the state it had.
pub struct DomBuilder {
    pub doc: Arc<Document>,
    interned: HashMap<Box<str>, Span>,
    /// Bytes and attributes nothing refers to any more.
    waste: usize,
}

impl Default for DomBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl DomBuilder {
    pub fn new() -> Self {
        let root = Node { parent: NONE, prev: NONE, next: NONE, first: NONE, last: NONE, kind: Kind::Document };
        Self {
            doc: Arc::new(Document {
                strings: String::new(),
                nodes: vec![root],
                attrs: Vec::new(),
                quirks: false,
                free: NONE,
                shadows: BTreeMap::new(),
                hosts: BTreeMap::new(),
            }),
            interned: HashMap::new(),
            waste: 0,
        }
    }

    pub fn from(doc: Arc<Document>) -> Self {
        Self { doc, interned: HashMap::new(), waste: 0 }
    }

    pub fn edit(&mut self) -> &mut Document {
        Arc::make_mut(&mut self.doc)
    }

    fn push_str(&mut self, s: &str) -> Span {
        let span = Span { start: self.doc.strings.len() as u32, len: s.len() as u32 };
        self.edit().strings.push_str(s);
        span
    }

    fn intern(&mut self, s: &str) -> Span {
        if s.is_empty() {
            return Span::default();
        }
        // Long values (inline styles, data attributes) are practically never repeated.
        if s.len() > 128 {
            return self.push_str(s);
        }
        if let Some(span) = self.interned.get(s) {
            return *span;
        }
        let span = self.push_str(s);
        self.interned.insert(s.into(), span);
        span
    }

    fn push(&mut self, kind: Kind) -> NodeId {
        let doc = self.edit();
        let node = Node { parent: NONE, prev: NONE, next: NONE, first: NONE, last: NONE, kind };
        if doc.free != NONE {
            let id = doc.free;
            doc.free = doc.nodes[id as usize].next;
            doc.nodes[id as usize] = node;
            return NodeId(id);
        }
        doc.nodes.push(node);
        NodeId(doc.nodes.len() as u32 - 1)
    }

    pub fn create_element(&mut self, name: &str, attrs: &[(String, String)]) -> NodeId {
        let name = self.intern(name);
        let start = self.doc.attrs.len() as u32;
        let count = attrs.len().min(u16::MAX as usize);
        for (n, v) in &attrs[..count] {
            let attr = Attr { name: self.intern(n), value: self.intern(v) };
            self.edit().attrs.push(attr);
        }
        self.push(Kind::Element { name, attrs: start, attr_count: count as u16 })
    }

    /// Same tag and attributes, no children.
    pub fn clone_element(&mut self, id: NodeId) -> NodeId {
        let mut kind = self.doc.node(id).kind;
        if let Kind::Element { attrs, attr_count, .. } = &mut kind
            && *attr_count > 0
        {
            let doc = self.edit();
            let from = *attrs as usize;
            *attrs = doc.attrs.len() as u32;
            doc.attrs.extend_from_within(from..from + *attr_count as usize);
        }
        self.push(kind)
    }

    /// A copy with everything inside.
    pub fn clone_tree(&mut self, id: NodeId) -> NodeId {
        let copy = self.clone_element(id);
        let mut open = vec![(id, copy)];
        while let Some((from, to)) = open.pop() {
            let mut next = self.doc.first_child(from);
            while let Some(c) = next {
                let new = self.clone_element(c);
                self.insert(to, new, None);
                open.push((c, new));
                next = self.doc.next(c);
            }
        }
        copy
    }

    /// Copies the children of a node of another document to the end of `to`.
    pub fn import(&mut self, other: &Document, from: NodeId, to: NodeId) {
        let mut open = vec![(from, to)];
        while let Some((from, to)) = open.pop() {
            for c in other.children(from) {
                let new = self.import_node(other, c);
                self.insert(to, new, None);
                open.push((c, new));
            }
        }
    }

    fn import_node(&mut self, other: &Document, id: NodeId) -> NodeId {
        match other.node(id).kind {
            Kind::Element { name, .. } => {
                let attrs: Vec<_> = other.attrs(id).map(|(a, b)| (a.to_string(), b.to_string())).collect();
                self.create_element(other.str(name), &attrs)
            }
            Kind::Text(s) => self.create_text(other.str(s)),
            Kind::Comment(s) => self.create_comment(other.str(s)),
            _ => self.create_fragment(),
        }
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        let span = self.push_str(text);
        self.push(Kind::Text(span))
    }

    pub fn create_comment(&mut self, text: &str) -> NodeId {
        let span = self.push_str(text);
        self.push(Kind::Comment(span))
    }

    pub fn create_fragment(&mut self) -> NodeId {
        self.push(Kind::Fragment)
    }

    /// Gives an element a shadow tree. Returns its top.
    pub fn attach_shadow(&mut self, host: NodeId) -> NodeId {
        let root = self.create_fragment();
        let doc = self.edit();
        doc.shadows.insert(host, root);
        doc.hosts.insert(root, host);
        root
    }

    /// Turns `<template shadowrootmode>` into shadow trees.
    pub fn declared_shadows(&mut self, inside: NodeId) {
        let doc = &self.doc;
        let declares = |n: &NodeId| {
            doc.tag(*n) == Some("template") && matches!(doc.attr(*n, "shadowrootmode"), Some("open" | "closed"))
        };
        // From the inside out, as moving the outer ones takes the others along.
        let mut all: Vec<NodeId> = doc.descendants(inside).filter(declares).collect();
        all.reverse();
        for t in all {
            let Some(host) = self.doc.parent_element(t).filter(|h| self.doc.shadow_root(*h).is_none()) else {
                continue;
            };
            let root = self.attach_shadow(host);
            while let Some(c) = self.doc.first_child(t) {
                self.insert(root, c, None);
            }
            self.free(t);
        }
    }

    /// Replaces the text of a text node or comment.
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        let (Kind::Text(old) | Kind::Comment(old)) = self.doc.node(id).kind else { return };
        self.waste += old.len as usize;
        let new = self.push_str(text);
        if let Kind::Text(s) | Kind::Comment(s) = &mut self.edit().nodes[id.0 as usize].kind {
            *s = new;
        }
        self.compact();
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let Kind::Element { attrs, attr_count, .. } = self.doc.node(id).kind else { return };
        let (from, count) = (attrs as usize, attr_count as usize);
        let place = self.doc.attrs(id).position(|(n, _)| n == name);
        if let Some(i) = place {
            // Values that change all the time are not worth remembering.
            self.waste += self.doc.attrs[from + i].value.len as usize;
            let value = self.push_str(value);
            self.edit().attrs[from + i].value = value;
        } else if count < u16::MAX as usize {
            let attr = Attr { name: self.intern(name), value: self.intern(value) };
            let doc = Arc::make_mut(&mut self.doc);
            if from + count != doc.attrs.len() {
                if let Kind::Element { attrs, .. } = &mut doc.nodes[id.0 as usize].kind {
                    *attrs = doc.attrs.len() as u32;
                }
                doc.attrs.extend_from_within(from..from + count);
                self.waste += count * size_of::<Attr>();
            }
            doc.attrs.push(attr);
            if let Kind::Element { attr_count, .. } = &mut doc.nodes[id.0 as usize].kind {
                *attr_count += 1;
            }
        }
        self.compact();
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let Some(i) = self.doc.attrs(id).position(|(n, _)| n == name) else { return };
        let doc = self.edit();
        if let Kind::Element { attrs, attr_count, .. } = &mut doc.nodes[id.0 as usize].kind {
            let from = *attrs as usize;
            doc.attrs.copy_within(from + i + 1..from + *attr_count as usize, from + i);
            *attr_count -= 1;
        }
    }

    /// Gives the room of a detached tree to new nodes.
    pub fn free(&mut self, id: NodeId) {
        self.detach(id);
        let all: Vec<NodeId> = std::iter::once(id).chain(self.doc.descendants(id)).collect();
        for n in all {
            if let Kind::Text(s) | Kind::Comment(s) = self.doc.node(n).kind {
                self.waste += s.len as usize;
            }
            let doc = self.edit();
            if let Some(root) = doc.shadows.remove(&n) {
                doc.hosts.remove(&root);
            }
            if let Some(host) = doc.hosts.remove(&n) {
                doc.shadows.remove(&host);
            }
            let next = std::mem::replace(&mut doc.free, n.0);
            doc.nodes[n.0 as usize] =
                Node { parent: NONE, prev: NONE, next, first: NONE, last: NONE, kind: Kind::Free };
        }
        self.compact();
    }

    /// Writes the texts anew once most of the buffer is garbage. The numbers
    /// of the nodes stay.
    fn compact(&mut self) {
        if self.waste < 32_768 || self.waste < self.doc.strings.len() / 2 {
            return;
        }
        self.waste = 0;
        self.interned.clear();
        let old = self.doc.clone();
        let doc = Document {
            strings: String::with_capacity(old.strings.len() / 2),
            nodes: old.nodes.clone(),
            attrs: Vec::with_capacity(old.attrs.len()),
            quirks: old.quirks,
            free: old.free,
            shadows: old.shadows.clone(),
            hosts: old.hosts.clone(),
        };
        self.doc = Arc::new(doc);
        for (i, n) in old.nodes.iter().enumerate() {
            let kind = match n.kind {
                Kind::Text(s) => Kind::Text(self.push_str(old.str(s))),
                Kind::Comment(s) => Kind::Comment(self.push_str(old.str(s))),
                Kind::Element { name, attrs, attr_count } => {
                    let name = self.intern(old.str(name));
                    let start = self.doc.attrs.len() as u32;
                    for a in &old.attrs[attrs as usize..attrs as usize + attr_count as usize] {
                        let attr = Attr { name: self.intern(old.str(a.name)), value: self.intern(old.str(a.value)) };
                        self.edit().attrs.push(attr);
                    }
                    Kind::Element { name, attrs: start, attr_count }
                }
                k => k,
            };
            self.edit().nodes[i].kind = kind;
        }
    }

    /// Adds the attributes that `id` does not have yet (`<html>`/`<body>` merging).
    pub fn merge_attrs(&mut self, id: NodeId, attrs: &[(String, String)]) {
        let mut all: Vec<(String, String)> = self.doc.attrs(id).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let before = all.len();
        for (n, v) in attrs {
            if !all.iter().any(|(m, _)| m == n) {
                all.push((n.clone(), v.clone()));
            }
        }
        if all.len() == before {
            return;
        }
        let tag = self.doc.tag(id).unwrap_or_default().to_string();
        let tmp = self.create_element(&tag, &all);
        let kind = self.doc.node(tmp).kind;
        self.edit().nodes[id.0 as usize].kind = kind;
    }

    pub fn detach(&mut self, id: NodeId) {
        let Node { parent, prev, next, .. } = *self.doc.node(id);
        if parent == NONE {
            return;
        }
        let doc = self.edit();
        match prev {
            NONE => doc.nodes[parent as usize].first = next,
            p => doc.nodes[p as usize].next = next,
        }
        match next {
            NONE => doc.nodes[parent as usize].last = prev,
            n => doc.nodes[n as usize].prev = prev,
        }
        let n = &mut doc.nodes[id.0 as usize];
        (n.parent, n.prev, n.next) = (NONE, NONE, NONE);
    }

    /// Inserts `id` under `parent`, before `before` or at the end.
    pub fn insert(&mut self, parent: NodeId, id: NodeId, before: Option<NodeId>) {
        self.detach(id);
        let next = before.map_or(NONE, |b| b.0);
        let prev = match before {
            Some(b) => self.doc.node(b).prev,
            None => self.doc.node(parent).last,
        };
        let doc = self.edit();
        match prev {
            NONE => doc.nodes[parent.0 as usize].first = id.0,
            p => doc.nodes[p as usize].next = id.0,
        }
        match next {
            NONE => doc.nodes[parent.0 as usize].last = id.0,
            n => doc.nodes[n as usize].prev = id.0,
        }
        let n = &mut doc.nodes[id.0 as usize];
        (n.parent, n.prev, n.next) = (parent.0, prev, next);
    }

    pub fn insert_text(&mut self, parent: NodeId, text: &str, before: Option<NodeId>) {
        let prev = match before {
            Some(b) => self.doc.prev(b),
            None => opt(self.doc.node(parent).last),
        };
        if let Some(p) = prev
            && let Kind::Text(old) = self.doc.node(p).kind
        {
            // Extend in place when the previous text is the tail of the buffer.
            let span = if (old.start + old.len) as usize == self.doc.strings.len() {
                self.push_str(text);
                Span { start: old.start, len: old.len + text.len() as u32 }
            } else {
                let joined = format!("{}{}", self.doc.str(old), text);
                self.push_str(&joined)
            };
            self.edit().nodes[p.0 as usize].kind = Kind::Text(span);
            return;
        }
        let span = self.push_str(text);
        let id = self.push(Kind::Text(span));
        self.insert(parent, id, before);
    }

    pub fn finish(mut self) -> Document {
        self.declared_shadows(Document::ROOT);
        let mut doc = Arc::unwrap_or_clone(self.doc);
        doc.strings.shrink_to_fit();
        doc.nodes.shrink_to_fit();
        doc.attrs.shrink_to_fit();
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every link must agree with the one that leads back.
    fn check(d: &Document) {
        for n in (0..d.len() as u32).map(NodeId) {
            let children: Vec<_> = d.children(n).collect();
            assert!(children.iter().all(|c| d.parent(*c) == Some(n)));
            assert_eq!(children.last().copied(), d.last_child(n));
            assert!(children.windows(2).all(|w| d.prev(w[1]) == Some(w[0])));
        }
    }

    #[test]
    fn editing() {
        let shared = Arc::new(crate::html::parse("<div id=a class=x><p>one</p>two<!--c--></div>"));
        let mut b = DomBuilder::from(shared.clone());
        let a = b.doc.by_id("a").expect("a");
        let copy = b.clone_tree(a);
        b.set_attr(copy, "id", "b");
        b.set_attr(a, "title", "t");
        b.set_attr(a, "class", "y");
        b.remove_attr(a, "id");
        b.insert(a, copy, b.doc.first_child(a));
        check(&b.doc);
        assert_eq!(b.doc.attrs(a).collect::<Vec<_>>(), [("class", "y"), ("title", "t")]);
        assert_eq!(b.doc.attrs(copy).collect::<Vec<_>>(), [("id", "b"), ("class", "x")]);
        assert_eq!(b.doc.text_content(a), "onetwoonetwo");
        // The shared one is as it was.
        assert_eq!(shared.attrs(a).collect::<Vec<_>>(), [("id", "a"), ("class", "x")]);
        assert_eq!(shared.text_content(a), "onetwo");
        let n = b.doc.len();
        b.free(copy);
        check(&b.doc);
        for _ in 0..5 {
            b.create_text("x");
        }
        assert_eq!(b.doc.len(), n);
    }

    #[test]
    fn changing_often_needs_no_memory() {
        let mut b = DomBuilder::from(Arc::new(crate::html::parse("<p id=a title=keep>text</p>")));
        let a = b.doc.by_id("a").expect("a");
        let t = b.doc.first_child(a).expect("text");
        for i in 0..20_000 {
            b.set_attr(a, "style", &format!("transform: translate({i}px, {i}px) rotate({i}deg)"));
            b.set_text(t, &format!("number {i}"));
        }
        assert!(b.doc.strings.len() < 200_000, "{}", b.doc.strings.len());
        assert_eq!((b.doc.attr(a, "title"), b.doc.text(t)), (Some("keep"), Some("number 19999")));
    }
}
