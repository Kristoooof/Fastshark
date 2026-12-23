//! Compact, arena based DOM.
//!
//! All text and attribute values of a document live in one string buffer and
//! nodes refer to each other by 32 bit indices. A node is 40 bytes, repeated
//! strings (tag names, class lists) are stored once per document.

use std::collections::HashMap;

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
    Element { name: Span, attrs: u32, attr_count: u16 },
    Text(Span),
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

/// An immutable, parsed document. Tabs showing the same bytes share one.
#[derive(Debug)]
pub struct Document {
    strings: String,
    nodes: Vec<Node>,
    attrs: Vec<Attr>,
    pub quirks: bool,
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

/// Mutable side of the DOM, used only while parsing.
pub struct DomBuilder {
    pub doc: Document,
    interned: HashMap<Box<str>, Span>,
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
            doc: Document { strings: String::new(), nodes: vec![root], attrs: Vec::new(), quirks: false },
            interned: HashMap::new(),
        }
    }

    fn push_str(&mut self, s: &str) -> Span {
        let span = Span { start: self.doc.strings.len() as u32, len: s.len() as u32 };
        self.doc.strings.push_str(s);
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
        let id = self.doc.nodes.len() as u32;
        self.doc.nodes.push(Node { parent: NONE, prev: NONE, next: NONE, first: NONE, last: NONE, kind });
        NodeId(id)
    }

    pub fn create_element(&mut self, name: &str, attrs: &[(String, String)]) -> NodeId {
        let name = self.intern(name);
        let start = self.doc.attrs.len() as u32;
        let count = attrs.len().min(u16::MAX as usize);
        for (n, v) in &attrs[..count] {
            let attr = Attr { name: self.intern(n), value: self.intern(v) };
            self.doc.attrs.push(attr);
        }
        self.push(Kind::Element { name, attrs: start, attr_count: count as u16 })
    }

    /// Same tag and attributes, no children. Attribute storage is shared.
    pub fn clone_element(&mut self, id: NodeId) -> NodeId {
        let kind = self.doc.node(id).kind;
        self.push(kind)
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
        self.doc.nodes[id.0 as usize].kind = self.doc.node(tmp).kind;
    }

    pub fn detach(&mut self, id: NodeId) {
        let Node { parent, prev, next, .. } = *self.doc.node(id);
        if parent == NONE {
            return;
        }
        match prev {
            NONE => self.doc.nodes[parent as usize].first = next,
            p => self.doc.nodes[p as usize].next = next,
        }
        match next {
            NONE => self.doc.nodes[parent as usize].last = prev,
            n => self.doc.nodes[n as usize].prev = prev,
        }
        let n = &mut self.doc.nodes[id.0 as usize];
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
        match prev {
            NONE => self.doc.nodes[parent.0 as usize].first = id.0,
            p => self.doc.nodes[p as usize].next = id.0,
        }
        match next {
            NONE => self.doc.nodes[parent.0 as usize].last = id.0,
            n => self.doc.nodes[n as usize].prev = id.0,
        }
        let n = &mut self.doc.nodes[id.0 as usize];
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
            self.doc.nodes[p.0 as usize].kind = Kind::Text(span);
            return;
        }
        let span = self.push_str(text);
        let id = self.push(Kind::Text(span));
        self.insert(parent, id, before);
    }

    pub fn finish(mut self) -> Document {
        self.doc.strings.shrink_to_fit();
        self.doc.nodes.shrink_to_fit();
        self.doc.attrs.shrink_to_fit();
        self.doc
    }
}
