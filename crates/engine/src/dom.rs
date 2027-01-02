//! Compact, arena based DOM.
//!
//! All text and attribute values of a document live in one string buffer and
//! nodes refer to each other by 32 bit indices. A node is 40 bytes, repeated
//! strings (tag names, class lists) are stored once per document.

use crate::fast::{HashMap, HashSet};
use crate::shared::{Pieces, Runs};
use std::cell::Cell;
use std::collections::BTreeMap;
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

/// The namespace of an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ns {
    Html,
    Svg,
    Math,
    None,
    Other(Arc<str>),
}

/// What only few nodes have. The parser makes hardly any of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Odd {
    /// An element whose name and namespace do not follow from its place.
    Element { ns: Ns, prefix: Option<Box<str>>, local: Box<str> },
    /// Counts as a comment otherwise.
    Doctype { name: Box<str>, public: Box<str>, system: Box<str> },
    /// The same; the comment has its text.
    Instruction { target: Box<str> },
    /// A text.
    Cdata,
}

#[derive(Clone, Debug, Default)]
struct Odds {
    nodes: BTreeMap<NodeId, Odd>,
    /// Namespaces of attributes, by element and name.
    attrs: BTreeMap<(NodeId, Box<str>), Arc<str>>,
}

#[derive(Clone, Copy, Debug)]
struct Attr {
    name: Span,
    value: Span,
}

/// A document. Tabs showing the same bytes share one, until a script changes it.
#[derive(Clone, Debug)]
pub struct Document {
    /// Bytes of whole texts.
    strings: Runs<u8, 16>,
    nodes: Pieces<Node>,
    attrs: Runs<Attr, 9>,
    pub quirks: bool,
    free: u32,
    /// Shadow trees by their host, and the other way round. Their top is a
    /// fragment without a parent, so nobody gets in by accident.
    shadows: BTreeMap<NodeId, NodeId>,
    /// A host that shows its own children in front of its shadow tree.
    adds: Option<NodeId>,
    hosts: BTreeMap<NodeId, NodeId>,
    /// Shadow trees that take the focus for their hosts.
    pub delegates: HashSet<NodeId>,
    odds: Arc<Odds>,
}

impl Document {
    pub const ROOT: NodeId = NodeId(0);

    fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    fn str(&self, s: Span) -> &str {
        // SAFETY: a span is one text as it was put in, or several that were
        // added to each other.
        unsafe { std::str::from_utf8_unchecked(self.strings.get(s.start, s.len as usize)) }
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

    /// Whether there is another page in it.
    pub fn is_frame(&self, id: NodeId) -> bool {
        matches!(self.tag(id), Some("iframe" | "frame"))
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

    /// Whether some element has a name or a namespace of its own.
    pub fn has_odd(&self) -> bool {
        self.odds.nodes.values().any(|o| matches!(o, Odd::Element { .. }))
    }

    pub fn odd(&self, id: NodeId) -> Option<&Odd> {
        if self.odds.nodes.is_empty() { None } else { self.odds.nodes.get(&id) }
    }

    /// Attributes with a namespace.
    fn names_of(&self, id: NodeId) -> Vec<(Box<str>, Arc<str>)> {
        let all = self.odds.attrs.range((id, "".into())..).take_while(|(k, _)| k.0 == id);
        all.map(|(k, ns)| (k.1.clone(), ns.clone())).collect()
    }

    /// The namespace that an attribute was given explicitly.
    pub fn attribute_ns(&self, id: NodeId, name: &str) -> Option<&str> {
        if self.odds.attrs.is_empty() {
            return None;
        }
        self.odds.attrs.get(&(id, name.into())).map(|n| &**n)
    }

    /// There was one, and its number waits for another.
    pub fn is_free(&self, id: NodeId) -> bool {
        matches!(self.node(id).kind, Kind::Free)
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

    /// Whether the shadow tree of this element comes after what it has itself.
    pub fn adds_to(&self, host: NodeId) -> bool {
        self.adds == Some(host)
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
        let f = Finder::new(self, Mark::Id(id));
        self.descendants(Self::ROOT).find(|n| f.has(*n))
    }

    pub fn attrs(&self, id: NodeId) -> impl Iterator<Item = (&str, &str)> + '_ {
        let all = match self.node(id).kind {
            Kind::Element { attrs, attr_count, .. } if attr_count > 0 => self.attrs.get(attrs, attr_count as usize),
            _ => &[],
        };
        all.iter().map(|a| (self.str(a.name), self.str(a.value)))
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
        self.strings.memory() + self.nodes.memory() + self.attrs.memory()
    }
}

fn opt(v: u32) -> Option<NodeId> {
    (v != NONE).then_some(NodeId(v))
}

/// What an element needs to have, at least.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark<'a> {
    Tag(&'a str),
    Id(&'a str),
    Class(&'a str),
}

/// Looks for the same mark in many elements. Equal texts mostly lie in the same
/// place, so they are only compared once.
pub struct Finder<'a> {
    doc: &'a Document,
    mark: Mark<'a>,
    /// Where the name of the attribute was the last time.
    name: Cell<Span>,
    seen: [Cell<(Span, bool)>; 32],
}

impl<'a> Finder<'a> {
    pub fn new(doc: &'a Document, mark: Mark<'a>) -> Self {
        // Nothing has an empty mark.
        Self { doc, mark, name: Cell::default(), seen: Default::default() }
    }

    fn fits(&self, s: Span) -> bool {
        let slot = &self.seen[(s.start ^ s.start >> 5) as usize % 32];
        let (known, fits) = slot.get();
        if known == s {
            return fits;
        }
        let text = self.doc.str(s);
        let fits = match self.mark {
            Mark::Tag(t) | Mark::Id(t) => text == t,
            Mark::Class(c) => text.split_ascii_whitespace().any(|t| t == c),
        };
        slot.set((s, fits));
        fits
    }

    pub fn has(&self, id: NodeId) -> bool {
        let Kind::Element { name, attrs, attr_count } = self.doc.node(id).kind else { return false };
        let wanted = match self.mark {
            Mark::Tag(_) => return self.fits(name),
            Mark::Id(_) => "id",
            Mark::Class(_) => "class",
        };
        if attr_count == 0 {
            return false;
        }
        let is_wanted = |a: &&Attr| {
            a.name == self.name.get()
                || a.name.len as usize == wanted.len() && self.doc.str(a.name) == wanted && {
                    self.name.set(a.name);
                    true
                }
        };
        let all = self.doc.attrs.get(attrs, attr_count as usize);
        all.iter().find(is_wanted).is_some_and(|a| self.fits(a.value))
    }
}

/// Mutable side of the DOM, for the parser and for scripts. Whoever else holds
/// the document keeps the state it had.
pub struct DomBuilder {
    /// There is, or was, an animation of a drawing in it.
    timed: bool,
    pub doc: Arc<Document>,
    interned: HashMap<Box<str>, Span>,
    /// Grows with every change.
    changes: u64,
    /// Grows whenever a node comes, goes or moves.
    moves: u64,
    /// Grows with every change of a `class`.
    classes: u64,
    /// How often each `id` was given to an element, once somebody wants to
    /// know.
    ids: Option<HashMap<Box<str>, u32>>,
    /// Bytes and attributes nothing refers to any more.
    waste: usize,
    /// The names of each node, see `names`, and what is made of them; 0 if
    /// nobody knows.
    marks: Vec<u128>,
    names: Vec<Box<[u64]>>,
}

impl Default for DomBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl DomBuilder {
    pub fn new() -> Self {
        let root = Node { parent: NONE, prev: NONE, next: NONE, first: NONE, last: NONE, kind: Kind::Document };
        let mut nodes = Pieces::default();
        nodes.push(root);
        Self {
            timed: false,
            doc: Arc::new(Document {
                strings: Runs::default(),
                nodes,
                attrs: Runs::default(),
                quirks: false,
                free: NONE,
                shadows: BTreeMap::new(),
                adds: None,
                hosts: BTreeMap::new(),
                delegates: HashSet::default(),
                odds: Arc::default(),
            }),
            interned: HashMap::default(),
            changes: 0,
            moves: 0,
            classes: 0,
            ids: None,
            waste: 0,
            marks: Vec::new(),
            names: Vec::new(),
        }
    }

    pub fn from(doc: Arc<Document>) -> Self {
        let timed = (0..doc.len() as u32).any(|n| doc.tag(NodeId(n)).is_some_and(crate::svg::timed::is_timed));
        Self {
            timed,
            doc,
            interned: HashMap::default(),
            changes: 0,
            moves: 0,
            classes: 0,
            ids: None,
            waste: 0,
            marks: Vec::new(),
            names: Vec::new(),
        }
    }

    fn id_given(&mut self, id: &str) {
        if let Some(l) = &mut self.ids {
            match l.get_mut(id) {
                Some(n) => *n = n.saturating_add(1),
                None => drop(l.insert(id.into(), 1)),
            }
            // Some pages never stop inventing new ones.
            if l.len() > 200_000 {
                self.ids = None;
            }
        }
    }

    /// How many elements may have this `id`, wherever they are. Rather too
    /// many than too few.
    pub fn with_id(&mut self, id: &str) -> u32 {
        if self.ids.is_none() {
            self.ids = Some(HashMap::default());
            let doc = self.doc.clone();
            (0..doc.len() as u32).filter_map(|n| doc.attr(NodeId(n), "id")).for_each(|i| self.id_given(i));
        }
        self.ids.as_ref().and_then(|l| l.get(id)).copied().unwrap_or(0)
    }

    /// Whether there may be animations of drawings in it.
    pub fn has_timed(&self) -> bool {
        self.timed
    }

    /// The same number as before means the same document as before.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn moves(&self) -> u64 {
        self.moves
    }

    pub fn classes(&self) -> u64 {
        self.classes
    }

    pub fn edit(&mut self) -> &mut Document {
        self.changes += 1;
        Arc::make_mut(&mut self.doc)
    }

    fn push_str(&mut self, s: &str) -> Span {
        Span { start: self.edit().strings.push(s.as_bytes()), len: s.len() as u32 }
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
            *doc.nodes.at(id as usize) = node;
            self.renamed(NodeId(id));
            return NodeId(id);
        }
        doc.nodes.push(node);
        NodeId(doc.nodes.len() as u32 - 1)
    }

    pub fn create_element(&mut self, name: &str, attrs: &[(String, String)]) -> NodeId {
        attrs.iter().filter(|a| a.0 == "id").for_each(|a| self.id_given(&a.1));
        self.timed |= crate::svg::timed::is_timed(name);
        let name = self.intern(name);
        let count = attrs.len().min(u16::MAX as usize);
        let list: Vec<Attr> =
            attrs[..count].iter().map(|(n, v)| Attr { name: self.intern(n), value: self.intern(v) }).collect();
        let start = if list.is_empty() { 0 } else { self.edit().attrs.push(&list) };
        self.push(Kind::Element { name, attrs: start, attr_count: count as u16 })
    }

    /// Same tag and attributes, no children.
    pub fn clone_element(&mut self, id: NodeId) -> NodeId {
        if self.ids.is_some()
            && let Some(name) = self.doc.attr(id, "id").map(str::to_string)
        {
            self.id_given(&name);
        }
        let mut kind = self.doc.node(id).kind;
        if let Kind::Element { attrs, attr_count, .. } = &mut kind
            && *attr_count > 0
        {
            *attrs = self.edit().attrs.repeat(*attrs, *attr_count as usize);
        }
        let copy = self.push(kind);
        if let Some(o) = self.doc.odd(id).cloned() {
            Arc::make_mut(&mut self.edit().odds).nodes.insert(copy, o);
        }
        if !self.doc.odds.attrs.is_empty() {
            for (name, ns) in self.doc.names_of(id) {
                Arc::make_mut(&mut self.edit().odds).attrs.insert((copy, name), ns);
            }
        }
        copy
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

    /// Copies a node of another document with all below it, also in shadow
    /// trees. `pairs` gets the old and the new number of each.
    pub fn adopt(&mut self, other: &Document, id: NodeId, pairs: &mut Vec<(NodeId, NodeId)>) -> NodeId {
        let first = pairs.len();
        // The copy waits below its parent, which is known by then.
        let mut todo = vec![(id, None, false)];
        while let Some((old, parent, shadow)) = todo.pop() {
            let new = match (other.tag(old), other.text(old), other.comment(old)) {
                (Some(tag), ..) => {
                    let attrs: Vec<(String, String)> = other.attrs(old).map(|(k, v)| (k.into(), v.into())).collect();
                    self.create_element(tag, &attrs)
                }
                (_, Some(t), _) => self.create_text(t),
                (.., Some(t)) => self.create_comment(t),
                _ => match parent.filter(|_| shadow) {
                    Some(host) => self.attach_shadow(host),
                    None => self.create_fragment(),
                },
            };
            self.copy_odd(other, old, new);
            if let Some(p) = parent.filter(|_| !shadow) {
                self.insert(p, new, None);
            }
            pairs.push((old, new));
            // The last one goes in first, so that they come out in order.
            let mut below: Vec<_> = other.children(old).map(|c| (c, Some(new), false)).collect();
            below.extend(other.shadow_root(old).map(|r| (r, Some(new), true)));
            todo.extend(below.into_iter().rev());
        }
        pairs[first].1
    }

    /// Copies the children of a node of another document to the end of `to`.
    pub fn import(&mut self, other: &Document, from: NodeId, to: NodeId) {
        let mut open = vec![(from, to)];
        while let Some((from, to)) = open.pop() {
            for c in other.children(from) {
                let new = self.import_node(other, c);
                self.copy_odd(other, c, new);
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

    pub fn create_odd_text(&mut self, text: &str, odd: Odd) -> NodeId {
        let id = self.create_text(text);
        Arc::make_mut(&mut self.edit().odds).nodes.insert(id, odd);
        id
    }

    pub fn create_odd_comment(&mut self, text: &str, odd: Odd) -> NodeId {
        let id = self.create_comment(text);
        Arc::make_mut(&mut self.edit().odds).nodes.insert(id, odd);
        id
    }

    /// An element of any namespace. Styles and the rest of the engine know the
    /// ones of drawings by names in small letters.
    pub fn create_named(&mut self, ns: Ns, prefix: Option<&str>, local: &str, attrs: &[(String, String)]) -> NodeId {
        let small = local.to_ascii_lowercase();
        let plain = ns == Ns::Html && prefix.is_none() && small == local;
        let id = self.create_element(if matches!(ns, Ns::Svg | Ns::Math) { &small } else { local }, attrs);
        if !plain {
            let odd = Odd::Element { ns, prefix: prefix.map(Into::into), local: local.into() };
            Arc::make_mut(&mut self.edit().odds).nodes.insert(id, odd);
        }
        id
    }

    pub fn name_attribute(&mut self, id: NodeId, name: &str, ns: &str) {
        let key = (id, name.into());
        if ns.is_empty() {
            if self.doc.odds.attrs.contains_key(&key) {
                Arc::make_mut(&mut self.edit().odds).attrs.remove(&key);
            }
        } else if self.doc.odds.attrs.get(&key).is_none_or(|n| **n != *ns) {
            Arc::make_mut(&mut self.edit().odds).attrs.insert(key, ns.into());
        }
    }

    /// What is special about a node goes along with its copy.
    fn copy_odd(&mut self, from: &Document, old: NodeId, new: NodeId) {
        if let Some(o) = from.odd(old).cloned() {
            Arc::make_mut(&mut self.edit().odds).nodes.insert(new, o);
        }
        for (name, ns) in from.names_of(old) {
            Arc::make_mut(&mut self.edit().odds).attrs.insert((new, name), ns);
        }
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

    /// A shadow tree for what the browser itself shows on top of an element.
    pub fn add_layer(&mut self, host: NodeId) -> NodeId {
        let root = self.attach_shadow(host);
        self.edit().adds = Some(host);
        root
    }

    pub fn drop_layer(&mut self) {
        let doc = self.edit();
        if let Some(root) = doc.adds.take().and_then(|h| doc.shadows.remove(&h)) {
            doc.hosts.remove(&root);
        }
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
            if self.doc.attr(t, "shadowrootdelegatesfocus").is_some() {
                self.edit().delegates.insert(root);
            }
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
        if let Kind::Text(s) | Kind::Comment(s) = &mut self.edit().nodes.at(id.0 as usize).kind {
            *s = new;
        }
        self.compact();
    }

    /// The names of every node as numbers, and one that is made of them all.
    /// To find them takes a while, so it is only done again for those that
    /// have changed.
    pub fn names(&mut self, make: impl Fn(&Document, NodeId) -> (u128, Box<[u64]>)) -> (&[u128], &[Box<[u64]>]) {
        self.marks.resize(self.doc.len(), 0);
        self.names.resize(self.doc.len(), Box::default());
        for (i, (m, n)) in self.marks.iter_mut().zip(&mut self.names).enumerate().filter(|(_, (m, _))| **m == 0) {
            (*m, *n) = make(&self.doc, NodeId(i as u32));
        }
        (&self.marks, &self.names)
    }

    fn renamed(&mut self, id: NodeId) {
        if let Some(m) = self.marks.get_mut(id.0 as usize) {
            *m = 0;
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        self.renamed(id);
        let Kind::Element { attrs, attr_count, .. } = self.doc.node(id).kind else { return };
        match name {
            "id" => self.id_given(value),
            "class" => self.classes += 1,
            _ => {}
        }
        let count = attr_count as usize;
        let place = self.doc.attrs(id).position(|(n, _)| n == name);
        if let Some(i) = place {
            // Values that change all the time are not worth remembering.
            self.waste += self.doc.attrs.get(attrs, count)[i].value.len as usize;
            let value = self.push_str(value);
            self.edit().attrs.get_mut(attrs, count)[i].value = value;
        } else if count < u16::MAX as usize {
            let attr = Attr { name: self.intern(name), value: self.intern(value) };
            let doc = self.edit();
            let mut start = attrs;
            if count == 0 {
                start = doc.attrs.push(&[attr]);
            } else if !doc.attrs.extend(attrs, count, &[attr]) {
                let mut all = doc.attrs.get(attrs, count).to_vec();
                all.push(attr);
                start = doc.attrs.push(&all);
                self.waste += count * size_of::<Attr>();
            }
            if let Kind::Element { attrs, attr_count, .. } = &mut self.edit().nodes.at(id.0 as usize).kind {
                (*attrs, *attr_count) = (start, *attr_count + 1);
            }
        }
        self.compact();
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let Some(i) = self.doc.attrs(id).position(|(n, _)| n == name) else { return };
        self.classes += u64::from(name == "class");
        self.renamed(id);
        let doc = self.edit();
        if let Kind::Element { attrs, attr_count, .. } = &mut doc.nodes.at(id.0 as usize).kind {
            doc.attrs.get_mut(*attrs, *attr_count as usize).copy_within(i + 1.., i);
            *attr_count -= 1;
        }
    }

    /// Gives the room of a detached tree to new nodes.
    pub fn free(&mut self, id: NodeId) {
        // Twice would put it twice where new nodes come from.
        if matches!(self.doc.node(id).kind, Kind::Free) {
            return;
        }
        self.detach(id);
        let all: Vec<NodeId> = std::iter::once(id).chain(self.doc.descendants(id)).collect();
        for n in all {
            if self.doc.odd(n).is_some() {
                Arc::make_mut(&mut self.edit().odds).nodes.remove(&n);
            }
            if !self.doc.odds.attrs.is_empty() {
                for (name, _) in self.doc.names_of(n) {
                    Arc::make_mut(&mut self.edit().odds).attrs.remove(&(n, name));
                }
            }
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
            *doc.nodes.at(n.0 as usize) =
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
            strings: Runs::default(),
            nodes: old.nodes.clone(),
            attrs: Runs::default(),
            quirks: old.quirks,
            free: old.free,
            shadows: old.shadows.clone(),
            adds: old.adds,
            hosts: old.hosts.clone(),
            delegates: old.delegates.clone(),
            odds: old.odds.clone(),
        };
        self.doc = Arc::new(doc);
        for (i, n) in old.nodes.iter().enumerate() {
            let kind = match n.kind {
                Kind::Text(s) => Kind::Text(self.push_str(old.str(s))),
                Kind::Comment(s) => Kind::Comment(self.push_str(old.str(s))),
                Kind::Element { name, attrs, attr_count } => {
                    let name = self.intern(old.str(name));
                    let list: Vec<Attr> = old
                        .attrs
                        .get(attrs, attr_count as usize)
                        .iter()
                        .map(|a| Attr { name: self.intern(old.str(a.name)), value: self.intern(old.str(a.value)) })
                        .collect();
                    let start = if list.is_empty() { 0 } else { self.edit().attrs.push(&list) };
                    Kind::Element { name, attrs: start, attr_count }
                }
                k => k,
            };
            self.edit().nodes.at(i).kind = kind;
        }
    }

    /// Adds the attributes that `id` does not have yet (`<html>`/`<body>` merging).
    pub fn merge_attrs(&mut self, id: NodeId, attrs: &[(String, String)]) {
        self.classes += 1;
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
        self.renamed(id);
        self.edit().nodes.at(id.0 as usize).kind = kind;
    }

    pub fn detach(&mut self, id: NodeId) {
        let Node { parent, prev, next, .. } = *self.doc.node(id);
        if parent == NONE {
            return;
        }
        self.moves += 1;
        let doc = self.edit();
        match prev {
            NONE => doc.nodes.at(parent as usize).first = next,
            p => doc.nodes.at(p as usize).next = next,
        }
        match next {
            NONE => doc.nodes.at(parent as usize).last = prev,
            n => doc.nodes.at(n as usize).prev = prev,
        }
        let n = doc.nodes.at(id.0 as usize);
        (n.parent, n.prev, n.next) = (NONE, NONE, NONE);
    }

    /// Inserts `id` under `parent`, before `before` or at the end.
    pub fn insert(&mut self, parent: NodeId, id: NodeId, before: Option<NodeId>) {
        self.detach(id);
        self.moves += 1;
        let next = before.map_or(NONE, |b| b.0);
        let prev = match before {
            Some(b) => self.doc.node(b).prev,
            None => self.doc.node(parent).last,
        };
        let doc = self.edit();
        match prev {
            NONE => doc.nodes.at(parent.0 as usize).first = id.0,
            p => doc.nodes.at(p as usize).next = id.0,
        }
        match next {
            NONE => doc.nodes.at(parent.0 as usize).last = id.0,
            n => doc.nodes.at(n as usize).prev = id.0,
        }
        let n = doc.nodes.at(id.0 as usize);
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
            let span = if self.edit().strings.extend(old.start, old.len as usize, text.as_bytes()) {
                Span { start: old.start, len: old.len + text.len() as u32 }
            } else {
                let joined = format!("{}{}", self.doc.str(old), text);
                self.push_str(&joined)
            };
            self.edit().nodes.at(p.0 as usize).kind = Kind::Text(span);
            return;
        }
        let span = self.push_str(text);
        let id = self.push(Kind::Text(span));
        self.insert(parent, id, before);
    }

    pub fn finish(self) -> Document {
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
