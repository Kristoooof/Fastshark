//! Nodes of the page as objects of JavaScript.

use super::lists::{self, What};
use super::names;
use super::{World, hook, world};
use crate::css::selector::{self, Selector};
use crate::dom::{Document, Finder, Mark, NodeId, Ns, Odd};
use crate::html;

use fastshark_js::heap::{Flags, world_of};
use fastshark_js::object::{HostClass, Kind, Native, Quick, Res};
use fastshark_js::value::{Key, Obj, Str, Value};
use fastshark_js::vm::{Call, Vm};
use std::rc::Rc;
use std::sync::Arc;

pub static NODE: HostClass = HostClass { name: "Node", get: None, set: None, delete: None, keys: None, list: None };

pub fn node_of(vm: &Vm, v: &Value) -> Option<NodeId> {
    match vm.heap.kind(v.as_obj()?) {
        Kind::Host(c, id) if std::ptr::eq(*c, &NODE) && world_of(*id) == vm.realm() => Some(NodeId(*id as u32)),
        _ => None,
    }
}

pub fn this(vm: &mut Vm, c: Call) -> Res<NodeId> {
    let v = vm.this(c);
    node_of(vm, &v).ok_or_else(|| vm.type_error("Illegal invocation"))
}

/// Whether it is a node of another page.
fn is_foreign(vm: &Vm, o: Obj) -> bool {
    matches!(vm.heap.kind(o), Kind::Host(c, id) if std::ptr::eq(*c, &NODE) && world_of(*id) != vm.realm())
}

/// A node that is to be put into this page. One of another page moves here.
fn arg_new(vm: &mut Vm, c: Call, i: usize) -> Res<NodeId> {
    let v = vm.arg(c, i);
    if let Some(o) = v.as_obj().filter(|o| is_foreign(vm, *o)) {
        move_here(vm, o);
    }
    arg_node(vm, c, i)
}

/// Moves a node of another world, with all that belongs to it, into the one
/// in use. The objects that scripts have go on being those of the nodes.
pub fn move_here(vm: &mut Vm, o: Obj) {
    let Kind::Host(_, id) = vm.heap.kind(o) else { return };
    let (from, node) = (world_of(*id), NodeId(*id as u32));
    let (doc, listened, inline) = vm.in_realm(from, |vm| {
        if world(vm).doc().parent(node).is_some() {
            remove(vm, node);
        }
        let w = world(vm);
        (w.dom.doc.clone(), w.listened.clone(), w.inline.clone())
    });
    if node == Document::ROOT || doc.host(node).is_some() {
        return;
    }
    let mut pairs = Vec::new();
    world(vm).dom.adopt(&doc, node, &mut pairs);
    let mut known = Vec::new();
    vm.in_realm(from, |vm| {
        for (old, new) in &pairs {
            let w = world(vm);
            if let Some(o) = w.wrappers.get(old.0) {
                w.wrappers.remove(old.0);
                known.push((o, *new));
            }
            if let Some(inside) = w.contents.remove(old) {
                let inside = wrap(vm, inside);
                known.extend(inside.as_obj().map(|o| (o, *new)));
            }
            let w = world(vm);
            if w.loader.started.contains(old) {
                w.loader.ended.push(*new);
            }
        }
        world(vm).free_unknown(node);
    });
    let started = vm.in_realm(from, |vm| std::mem::take(&mut world(vm).loader.ended));
    let w = world(vm);
    w.loader.started.extend(started);
    w.listened.extend(listened);
    w.inline.extend(inline);
    for (o, new) in known {
        if world(vm).doc().tag(new) == Some("template")
            && !matches!(vm.heap.kind(o), Kind::Host(_, id) if pairs.iter().any(|p| p.0.0 == *id as u32))
        {
            // The content of a template.
            move_here(vm, o);
            if let Kind::Host(_, id) = vm.heap.kind(o) {
                let inside = NodeId(*id as u32);
                world(vm).contents.insert(new, inside);
            }
            continue;
        }
        let id = here(vm, new.0);
        *vm.heap.kind_mut(o) = Kind::Host(&NODE, id);
        world(vm).wrappers.insert(new.0, o);
        vm.heap.keep(o);
    }
}

pub fn arg_node(vm: &mut Vm, c: Call, i: usize) -> Res<NodeId> {
    let v = vm.arg(c, i);
    node_of(vm, &v).ok_or_else(|| vm.type_error(&format!("parameter {} is not of type 'Node'.", i + 1)))
}

pub fn arg_text(vm: &mut Vm, c: Call, i: usize) -> Res<String> {
    let v = vm.arg(c, i);
    Ok(vm.to_str(&v)?.to_text())
}

pub fn text_value(s: &str) -> Value {
    Value::Str(Str::new(s))
}

/// What an object of the world in use keeps: this and the number of the world.
pub fn here(vm: &Vm, what: u32) -> u64 {
    u64::from(vm.realm()) << 32 | u64::from(what)
}

/// The object of a node; always the same one.
pub fn wrap(vm: &mut Vm, id: NodeId) -> Value {
    let w = world(vm);
    if let Some(o) = w.wrappers.get(id.0) {
        return Value::Obj(o);
    }
    let proto = w.proto_of(id);
    let o = vm.alloc(proto, Kind::Host(&NODE, here(vm, id.0)));
    world(vm).wrappers.insert(id.0, o);
    vm.heap.keep(o);
    Value::Obj(o)
}

pub fn wrap_or_null(vm: &mut Vm, id: Option<NodeId>) -> Value {
    id.map_or(Value::Null, |n| wrap(vm, n))
}

/// A `NodeList`, or an `HTMLCollection`.
pub fn list(vm: &mut Vm, nodes: &[NodeId], elements: bool) -> Value {
    let items = nodes.iter().map(|n| wrap(vm, *n)).collect();
    let proto = world(vm).lists[usize::from(elements)];
    let l = vm.alloc(proto, Kind::Array(items));
    vm.heap.get_mut(l).disguised = true;
    Value::Obj(l)
}

impl World {
    pub fn doc(&self) -> &Document {
        &self.dom.doc
    }

    /// Whether the node belongs to a drawing.
    pub fn is_svg(&self, id: NodeId, tag: &str) -> bool {
        let doc = self.doc();
        let around = std::iter::successors(doc.parent(id), |n| doc.parent(*n))
            .filter_map(|n| doc.tag(n))
            .find(|t| matches!(*t, "svg" | "foreignobject"));
        tag == "svg" || around == Some("svg") || !self.protos.contains_key(tag) && self.is_svg_tag(tag)
    }

    fn is_svg_tag(&self, tag: &str) -> bool {
        self.protos.contains_key(&format!("svg:{tag}") as &str)
            || matches!(tag, "animate" | "animatetransform" | "marker" | "desc" | "metadata" | "textpath" | "view")
            || tag.starts_with("fe") && tag.len() > 4
    }

    fn proto_of(&self, id: NodeId) -> Option<Obj> {
        let doc = self.doc();
        let get = |n: &str| self.protos.get(n).copied();
        if self.is_document(id) {
            return get(if self.is_xml(id) { "#xml" } else { "#document" });
        }
        if let Some(o) = doc.odd(id) {
            match o {
                Odd::Doctype { .. } => return get("#doctype"),
                Odd::Instruction { .. } => return get("#instruction"),
                Odd::Cdata => return get("#cdata"),
                Odd::Element { ns: Ns::Math, .. } => return get("math:*"),
                Odd::Element { ns: Ns::None | Ns::Other(_), .. } => return get("#element"),
                Odd::Element { ns: Ns::Html, local, .. } => {
                    let known = self.protos.contains_key(&**local) && local.bytes().all(|b| !b.is_ascii_uppercase());
                    return get(if known { local } else { "#unknown" });
                }
                Odd::Element { local, .. } => {
                    let small = local.to_ascii_lowercase();
                    return get(&format!("svg:{small}")).or_else(|| get("svg:*"));
                }
            }
        }
        let Some(tag) = doc.tag(id) else {
            return get(match () {
                () if doc.host(id).is_some() => "#shadow",
                () if doc.text(id).is_some() => "#text",
                () if doc.comment(id).is_some() => "#comment",
                () => "#fragment",
            });
        };
        // Custom elements get their class when they are upgraded.
        if self.customs.contains_key(tag) {
            return get("*");
        }
        if self.is_svg(id, tag) {
            return get(&format!("svg:{tag}")).or_else(|| get("svg:*"));
        }
        let plain = matches!(
            tag,
            "abbr"
                | "address"
                | "article"
                | "aside"
                | "b"
                | "bdi"
                | "bdo"
                | "cite"
                | "code"
                | "dd"
                | "dfn"
                | "dt"
                | "em"
                | "figcaption"
                | "figure"
                | "footer"
                | "header"
                | "hgroup"
                | "i"
                | "kbd"
                | "main"
                | "mark"
                | "nav"
                | "noscript"
                | "rp"
                | "rt"
                | "ruby"
                | "s"
                | "samp"
                | "search"
                | "section"
                | "small"
                | "strong"
                | "sub"
                | "summary"
                | "sup"
                | "u"
                | "var"
                | "wbr"
                | "center"
                | "big"
                | "tt"
                | "strike"
        );
        let math = std::iter::successors(Some(id), |n| doc.parent(*n)).any(|n| doc.tag(n) == Some("math"));
        get(tag).or_else(|| {
            get(if math {
                "math:*"
            } else if plain || tag.contains('-') {
                "*"
            } else {
                "?"
            })
        })
    }

    pub fn is_connected(&self, id: NodeId) -> bool {
        self.doc().is_connected(id)
    }

    /// The page has to be laid out again if this node is part of it.
    pub fn touch(&mut self, id: NodeId) {
        if !self.changed && self.is_connected(id) {
            self.changed = true;
        }
    }

    /// Selectors are used again and again.
    pub fn selector(&mut self, text: &str) -> Option<Arc<Vec<Selector>>> {
        // Where the mouse is only matters to styles that ask for it.
        if text.contains(":hover") && self.session.state.hover != self.over {
            Arc::make_mut(&mut self.session.state).hover = self.over;
        }
        if let Some(s) = self.selectors.get(text) {
            return Some(s.clone());
        }
        let parsed = Arc::new(selector::parse_list(text).filter(|l| !l.is_empty())?);
        if self.selectors.len() > 500 {
            self.selectors.clear();
        }
        self.selectors.insert(text.into(), parsed.clone());
        Some(parsed)
    }

    /// Elements inside of `root` that match, in document order.
    pub fn select(&mut self, root: NodeId, text: &str, first: bool) -> Option<Vec<NodeId>> {
        // The two most frequent kinds need no selector at all.
        let simple = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if let Some(id) = text.strip_prefix('#').filter(|s| simple(s) && !s.as_bytes()[0].is_ascii_digit())
            && root == Document::ROOT
            && first
        {
            return Some(self.by_id(id).into_iter().collect());
        }
        // Many ask the same again and again.
        if self.found.0 != self.dom.changes() {
            self.found.0 = self.dom.changes();
            self.found.1.clear();
        }
        if let Some((_, l)) = self.found.1.iter().find(|(k, _)| k.0 == root && k.1 == first && *k.2 == *text) {
            return Some(l.clone());
        }
        let list = self.selector(text)?;
        let l = self.search(root, &list, text.contains(":scope"), first);
        if list.iter().all(Selector::is_lasting) && l.len() < 2000 {
            if self.found.1.len() == 16 {
                self.found.1.pop_front();
            }
            self.found.1.push_back(((root, first, text.into()), l.clone()));
        }
        Some(l)
    }

    fn search(&self, root: NodeId, list: &[Selector], scope: bool, first: bool) -> Vec<NodeId> {
        let scoped;
        let state = if scope {
            let mut s = crate::State::clone(&self.session.state);
            s.scope = Some(root);
            scoped = s;
            &scoped
        } else {
            &self.session.state
        };
        let doc = self.doc();
        let all = doc.descendants(root);
        let limit = if first { 1 } else { usize::MAX };
        if let [one] = list
            && one.pseudo.is_none()
            && let Some((mark, is_all)) = one.mark()
        {
            let f = Finder::new(doc, mark);
            return all.filter(|n| f.has(*n) && (is_all || one.matches(doc, *n, state))).take(limit).collect();
        }
        let hit =
            |n: &NodeId| doc.is_element(*n) && list.iter().any(|s| s.pseudo.is_none() && s.matches(doc, *n, state));
        all.filter(hit).take(limit).collect()
    }

    pub fn by_id(&mut self, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        let count = self.dom.with_id(id);
        if count == 0 {
            return None;
        }
        // With several of them it matters which one comes first.
        if count == 1
            && let Some(n) = self.ids.get(id)
            && (n.0 as usize) < self.doc().len()
            && self.doc().attr(*n, "id") == Some(id)
            && self.doc().top(*n) == Document::ROOT
        {
            return Some(*n);
        }
        let n = self.doc().by_id(id)?;
        if self.ids.len() > 5000 {
            self.ids.clear();
        }
        self.ids.insert(id.into(), n);
        Some(n)
    }
}

pub fn exception(vm: &mut Vm, name: &str, message: &str) -> Value {
    let args = [text_value(name), text_value(message)];
    hook(vm, "exception", &args).unwrap_or_else(|e| e)
}

// ---- Changing the tree ----

/// What a `MutationObserver` wants to know.
pub struct Watch {
    pub observer: u32,
    pub what: u8,
    /// Only these attributes.
    pub names: Option<Box<[Box<str>]>>,
}

/// Bits of `Watch::what`, as the script puts them together.
mod wants {
    pub const ATTRIBUTES: u8 = 1;
    pub const CHILDREN: u8 = 2;
    pub const TEXT: u8 = 4;
    pub const INSIDE: u8 = 8;
    pub const OLD_ATTRIBUTES: u8 = 16;
    pub const OLD_TEXT: u8 = 32;
}

impl World {
    /// Without a node the observer is not interested in anything any more.
    pub fn watch(&mut self, node: Option<NodeId>, w: Watch) {
        self.watches.retain(|(n, x)| x.observer != w.observer || node.is_some_and(|node| *n != node));
        match node {
            Some(n) => self.watches.push((n, Rc::new(w))),
            None => self.passing.values_mut().for_each(|l| l.retain(|x| x.observer != w.observer)),
        }
        self.observing = !self.watches.is_empty();
    }

    /// Everybody who looks at this node, or at something around it.
    fn watchers(&self, id: NodeId) -> impl Iterator<Item = &Rc<Watch>> {
        let mut around: Vec<NodeId> = vec![id];
        while let Some(p) = self.doc().parent(around[around.len() - 1]) {
            around.push(p);
        }
        let sees = move |n: NodeId, x: &Watch| n == id || x.what & wants::INSIDE != 0;
        let near = around.clone();
        let own = self.watches.iter().filter(move |(n, x)| near.contains(n) && sees(*n, x)).map(|(_, x)| x);
        let gone = around.into_iter().filter(|_| !self.passing.is_empty()).filter_map(|n| self.passing.get(&n));
        own.chain(gone.flatten())
    }

    /// The numbers of those who want to hear of such a change.
    fn interested(&self, id: NodeId, what: u8, name: Option<&str>) -> Vec<Value> {
        let old = if what == wants::ATTRIBUTES { wants::OLD_ATTRIBUTES } else { wants::OLD_TEXT };
        let mut found: Vec<(u32, bool)> = Vec::new();
        for x in self.watchers(id) {
            if x.what & what == 0 || x.names.as_ref().is_some_and(|l| !l.iter().any(|n| Some(&**n) == name)) {
                continue;
            }
            let wants_old = x.what & old != 0;
            match found.iter_mut().find(|f| f.0 == x.observer) {
                Some(f) => f.1 |= wants_old,
                None => found.push((x.observer, wants_old)),
            }
        }
        found.into_iter().map(|(n, old)| Value::Num(f64::from(n) * 2.0 + f64::from(u8::from(old)))).collect()
    }
}

/// Tells observers about something that is no change of the tree.
fn changed(vm: &mut Vm, id: NodeId, name: Option<&str>, old: Value) {
    let what = if name.is_some() { wants::ATTRIBUTES } else { wants::TEXT };
    let who = world(vm).interested(id, what, name);
    if who.is_empty() {
        return;
    }
    let (kind, name) = match name {
        Some(n) => ("attributes", text_value(n)),
        None => ("characterData", Value::Null),
    };
    let (node, who) = (wrap(vm, id), Value::Obj(vm.new_array(who)));
    let args = [text_value(kind), node, Value::Null, Value::Null, Value::Null, Value::Null, name, old, who];
    let _ = hook(vm, "mutated", &args);
}

pub fn records(
    vm: &mut Vm,
    target: NodeId,
    added: &[NodeId],
    removed: &[NodeId],
    at: (Option<NodeId>, Option<NodeId>),
) {
    if !world(vm).observing {
        return;
    }
    let w = world(vm);
    let who = w.interested(target, wants::CHILDREN, None);
    if !removed.is_empty() {
        let follow: Vec<Rc<Watch>> = w.watchers(target).filter(|x| x.what & wants::INSIDE != 0).cloned().collect();
        if !follow.is_empty() {
            for n in removed {
                w.passing.insert(*n, follow.clone());
            }
            if who.is_empty() {
                let _ = hook(vm, "notifyLater", &[]);
            }
        }
    }
    if who.is_empty() {
        return;
    }
    let args = [
        text_value("childList"),
        wrap(vm, target),
        list(vm, added, false),
        list(vm, removed, false),
        wrap_or_null(vm, at.0),
        wrap_or_null(vm, at.1),
        Value::Null,
        Value::Null,
        Value::Obj(vm.new_array(who)),
    ];
    let _ = hook(vm, "mutated", &args);
}

/// Tells slots that something else lies in them, once the script is done.
fn tell_slots(vm: &mut Vm) {
    let w = world(vm);
    if w.slotted.is_empty() || w.slots_told {
        return;
    }
    if !w.listened.contains("slotchange") {
        w.slotted.clear();
        return;
    }
    w.slots_told = true;
    let _ = hook(vm, "slotsLater", &[]);
}

/// Tells custom elements that they left the document or came into it.
fn customs_moved(vm: &mut Vm, gone: Vec<NodeId>, came: Vec<NodeId>) {
    if gone.is_empty() && came.is_empty() {
        return;
    }
    let lists = [gone, came].map(|l| {
        let all = l.into_iter().map(|n| wrap(vm, n)).collect();
        Value::Obj(vm.new_array(all))
    });
    let _ = hook(vm, "customMoved", &lists);
}

/// Takes a node out of its place.
pub fn remove(vm: &mut Vm, id: NodeId) {
    let custom = take_out(vm, id);
    customs_moved(vm, custom, Vec::new());
}

/// The same without telling the custom elements that it returns.
fn take_out(vm: &mut Vm, id: NodeId) -> Vec<NodeId> {
    let mut custom = Vec::new();
    let w = world(vm);
    let Some(parent) = w.doc().parent(id) else { return custom };
    let around = (w.doc().prev(id), w.doc().next(id));
    let connected = w.is_connected(id);
    super::ranges::node_goes(vm, id, parent);
    let w = world(vm);
    if !w.documents.is_empty() {
        let owner = w.owner_of(id);
        if owner != Document::ROOT {
            w.owners.insert(id, owner);
        }
    }
    w.dom.detach(id);
    w.left(parent, id);
    if connected {
        w.changed = true;
        w.children_changed(parent, &[]);
        let gone: Vec<NodeId> = std::iter::once(id).chain(w.dom.doc.deep(id)).collect();
        w.nodes_gone(gone);
        let mut sheets = false;
        let mut focus = false;
        let mut slots = false;
        let mut films = Vec::new();
        let mut frames = Vec::new();
        let mut full = false;
        for n in std::iter::once(id).chain(w.dom.doc.deep(id)) {
            let Some(tag) = w.dom.doc.tag(n) else { continue };
            slots |= tag == "slot";
            full |= w.full && w.dom.doc.attr(n, "data-fastshark-fullscreen").is_some();
            sheets |= matches!(tag, "style" | "link");
            focus |= w.session.state.focus == Some(n);
            if tag == "iframe" {
                frames.push(n);
            }
            if matches!(tag, "video" | "audio") && w.wrappers.get(n.0).is_some() {
                films.push(n);
            }
            if w.customs.contains_key(tag) {
                custom.push(n);
            }
        }
        if sheets {
            w.sheets_moved(parent);
        }
        if slots {
            w.slot_moved(parent);
        }
        if focus {
            let doc = w.dom.doc.clone();
            w.session.focus(&doc, None);
        }
        films.into_iter().for_each(|n| media_changed(vm, n, "out"));
        frames.into_iter().for_each(|n| super::frames::disconnected(vm, n));
        if full {
            let _ = hook(vm, "fullscreen", &[Value::Bool(false)]);
        }
    }
    tell_slots(vm);
    records(vm, parent, &[], &[id], around);
    custom
}

/// Removes all children. Those no script knows about are gone for good.
pub fn clear(vm: &mut Vm, id: NodeId) {
    let children: Vec<NodeId> = world(vm).doc().children(id).collect();
    if children.is_empty() {
        return;
    }
    let observing = std::mem::take(&mut world(vm).observing);
    for c in &children {
        remove(vm, *c);
    }
    world(vm).observing = observing;
    records(vm, id, &[], &children, (None, None));
    let w = world(vm);
    for c in children {
        w.free_unknown(c);
    }
}

/// Whether a node may be put there.
pub fn may_insert(vm: &mut Vm, parent: NodeId, child: NodeId, before: Option<NodeId>) -> Res<()> {
    may_put(vm, parent, child, before, None)
}

/// The same, perhaps in the place of another child, which `old` is.
fn may_put(vm: &mut Vm, parent: NodeId, child: NodeId, before: Option<NodeId>, old: Option<NodeId>) -> Res<()> {
    let w = world(vm);
    let doc = w.doc();
    let takes = doc.is_element(parent) || w.is_document(parent) || doc.is_fragment(parent);
    // What lies in a template or a shadow tree is inside of the element as well.
    let mut circle = false;
    let mut at = Some(parent);
    while let Some(n) = at {
        circle |= n == child;
        let host = doc.host(n).or_else(|| w.contents.iter().find(|(_, c)| **c == n).map(|(t, _)| *t));
        at = doc.parent(n).or(host);
    }
    if !takes || circle {
        return Err(exception(vm, "HierarchyRequestError", "The new child element contains the parent."));
    }
    if before.or(old).is_some_and(|b| doc.parent(b) != Some(parent)) {
        let m = "The node before which the new node is to be inserted is not a child of this node.";
        return Err(exception(vm, "NotFoundError", m));
    }
    let is_doctype = |n: NodeId| matches!(doc.odd(n), Some(Odd::Doctype { .. }));
    let mut wrong = w.is_document(child) || doc.host(child).is_some();
    if w.is_document(parent) {
        let new: Vec<NodeId> = if doc.is_fragment(child) { doc.children(child).collect() } else { vec![child] };
        let others = |f: &dyn Fn(NodeId) -> bool| doc.children(parent).any(|n| Some(n) != old && f(n));
        // Those at the place and behind it, and those before.
        let next = old.or(before);
        let from = |start: Option<NodeId>| std::iter::successors(start, |n| doc.next(*n));
        let behind = || from(next).filter(|n| Some(*n) != old);
        let ahead = || {
            let last = match next {
                Some(n) => doc.prev(n),
                None => doc.last_child(parent),
            };
            std::iter::successors(last, |n| doc.prev(*n))
        };
        let elements = new.iter().filter(|n| doc.is_element(**n)).count();
        wrong |= new.iter().any(|n| doc.text(*n).is_some()) || elements > 1;
        if elements == 1 {
            wrong |= others(&|n| doc.is_element(n)) || behind().any(is_doctype);
        }
        if is_doctype(child) {
            wrong |= others(&is_doctype) || ahead().any(|n| doc.is_element(n));
        }
    } else {
        wrong |= is_doctype(child);
    }
    if wrong {
        return Err(exception(vm, "HierarchyRequestError", "A node of this kind may not be inserted there."));
    }
    Ok(())
}

/// Puts a node, or everything in a fragment, before `before`.
pub fn insert(vm: &mut Vm, parent: NodeId, child: NodeId, before: Option<NodeId>) -> Res<()> {
    may_insert(vm, parent, child, before)?;
    let doc = world(vm).doc();
    let before = if before == Some(child) { doc.next(child) } else { before };
    let all: Vec<NodeId> = if doc.is_fragment(child) { doc.children(child).collect() } else { vec![child] };
    if all.is_empty() {
        return Ok(());
    }
    let mut gone = Vec::new();
    if doc.is_fragment(child) {
        all.iter().for_each(|n| world(vm).dom.detach(*n));
        records(vm, child, &[], &all, (None, None));
    } else if doc.parent(child).is_some() {
        gone = take_out(vm, child);
    }
    let w = world(vm);
    let previous = before.map_or_else(|| w.doc().last_child(parent), |b| w.doc().prev(b));
    all.iter().for_each(|n| w.dom.insert(parent, *n, before));
    if !w.owners.is_empty() {
        for n in &all {
            w.owners.remove(n);
        }
    }
    let connected = w.is_connected(parent);
    if matches!(w.doc().tag(parent), Some("video" | "audio")) {
        for what in ["source", "track"] {
            if all.iter().any(|n| world(vm).doc().tag(*n) == Some(what)) {
                media_changed(vm, parent, what);
            }
        }
    }
    if world(vm).doc().tag(parent) == Some("style") {
        style_changed(vm, parent);
    }
    super::ranges::nodes_came(vm, parent, &all);
    records(vm, parent, &all, &[], (previous, before));
    if connected {
        world(vm).changed = true;
        world(vm).children_changed(parent, &all);
        now_connected(vm, &all, gone)?;
        tell_slots(vm);
    } else {
        customs_moved(vm, gone, Vec::new());
    }
    Ok(())
}

/// Tells the prelude about an element of a film.
pub fn media_changed(vm: &mut Vm, id: NodeId, what: &str) {
    let e = wrap(vm, id);
    let _ = hook(vm, "mediaChanged", &[e, text_value(what)]);
}

fn now_connected(vm: &mut Vm, all: &[NodeId], gone: Vec<NodeId>) -> Res<()> {
    let w = world(vm);
    let (mut custom, mut scripts, mut films, mut styles) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut frames, mut marquees) = (Vec::new(), Vec::new());
    for root in all {
        for n in std::iter::once(*root).chain(w.dom.doc.deep(*root)) {
            match w.dom.doc.tag(n) {
                Some(t @ ("style" | "link" | "base")) => {
                    if t == "style" && w.listened.contains("load") {
                        styles.push(n);
                    }
                    w.sheets_moved(n);
                }
                Some("slot") => w.slot_moved(n),
                Some("script") => scripts.push(n),
                Some("video" | "audio") => films.push(n),
                Some("marquee") => marquees.push(n),
                Some("iframe") => frames.push(n),
                Some("meta") => w.page.rules.look_at(&w.dom.doc, n),
                Some(t) if w.customs.contains_key(t) => custom.push(n),
                _ => {}
            }
        }
    }
    customs_moved(vm, gone, custom);
    for n in styles {
        let e = wrap(vm, n);
        hook(vm, "sheetReady", &[e])?;
    }
    for n in films {
        media_changed(vm, n, "in");
    }
    for n in marquees {
        let e = wrap(vm, n);
        hook(vm, "marquee", &[e])?;
    }
    frames.into_iter().for_each(|n| super::frames::connected(vm, n));
    for n in scripts {
        super::load::script_connected(vm, n);
    }
    Ok(())
}

pub fn set_attr(vm: &mut Vm, id: NodeId, name: &str, value: Option<&str>) {
    let w = world(vm);
    let old = w.doc().attr(id, name).map(str::to_string);
    if old.as_deref() == value && !w.observing {
        // Still the same, but a picture is asked for again.
        if !(name == "src" && matches!(w.doc().tag(id), Some("img" | "video" | "audio"))) {
            return;
        }
    }
    if value.is_none() && w.attr_nodes {
        let args = [wrap(vm, id), text_value(name)];
        let _ = hook(vm, "attributeGone", &args);
    }
    let w = world(vm);
    match value {
        Some(v) => w.dom.set_attr(id, name, v),
        None => w.dom.remove_attr(id, name),
    }
    w.touch(id);
    if w.changed {
        w.attribute_changed(id, Some(name), old.as_deref().unwrap_or_default(), value.unwrap_or_default());
    }
    if name == "slot" || name == "name" {
        tell_slots(vm);
    }
    let w = world(vm);
    let tag = w.doc().tag(id).unwrap_or_default().to_string();
    if let Some(event) = name.strip_prefix("on") {
        w.inline.insert(event.into());
        w.listened.insert(event.into());
    }
    if matches!(tag.as_str(), "link" | "style" | "base") {
        if name == "href" {
            w.rules.remove(&id);
        }
        w.sheets_moved(id);
    }
    if name == "style" && w.rule_styles.contains(&id) {
        let e = wrap(vm, id);
        let _ = hook(vm, "ruleStyle", &[e]);
        return;
    }
    if tag == "iframe" {
        return super::frames::attribute(vm, id, name);
    }
    if tag == "img" && matches!(name, "src" | "srcset" | "sizes") {
        w.image_changed(id);
    }
    // It decides about a picture next to it.
    if tag == "source" {
        let doc = w.doc();
        let picture = doc.parent(id).filter(|p| doc.tag(*p) == Some("picture"));
        let shown = picture.and_then(|p| doc.children(p).find(|n| doc.tag(*n) == Some("img")));
        if let Some(i) = shown {
            w.touched.insert(i);
            w.changed = true;
            w.image_changed(i);
        }
    }
    if tag == "canvas" && matches!(name, "width" | "height") {
        w.canvas_resized(id);
    }
    if tag == "script" && name == "src" && value.is_some() && w.is_connected(id) {
        super::load::script_connected(vm, id);
    }
    if matches!(tag.as_str(), "video" | "audio") && (name == "src" && value.is_some() || name == "controls") {
        media_changed(vm, id, name);
    }
    if tag == "track"
        && name == "src"
        && let Some(p) = world(vm).doc().parent(id).filter(|p| world(vm).films.contains_key(p))
    {
        media_changed(vm, p, "track");
    }
    let w = world(vm);
    let watched = w.customs.get(&tag as &str).is_some_and(|c| c.1.iter().any(|a| a == name));
    let old = old.map_or(Value::Null, |o| text_value(&o));
    if w.observing {
        changed(vm, id, Some(name), old.clone());
    }
    if watched {
        let e = wrap(vm, id);
        let new = value.map_or(Value::Null, text_value);
        let _ = hook(vm, "customAttribute", &[e, text_value(name), old, new]);
    }
}

fn style_changed(vm: &mut Vm, id: NodeId) {
    let w = world(vm);
    w.sheets_moved(id);
    w.rules.remove(&id);
    if w.wrappers.get(id.0).is_some() {
        let e = wrap(vm, id);
        let _ = hook(vm, "sheetReset", &[e]);
    }
}

fn set_text(vm: &mut Vm, id: NodeId, text: &str) {
    let units = |s: &str| s.encode_utf16().count();
    let old = if world(vm).ranging {
        let doc = world(vm).doc();
        doc.text(id).or_else(|| doc.comment(id)).map_or(0, units)
    } else {
        0
    };
    change_text(vm, id, text, (0, old, units(text)));
}

/// The same if only a part is different: from where, how much went, and how
/// much came.
pub fn change_text(vm: &mut Vm, id: NodeId, text: &str, change: (usize, usize, usize)) {
    let w = world(vm);
    let old = w.doc().text(id).or_else(|| w.doc().comment(id)).unwrap_or_default().to_string();
    if old == text && !w.observing {
        return;
    }
    w.dom.set_text(id, text);
    w.touch(id);
    if let Some(p) = w.doc().parent(id).filter(|_| w.changed) {
        w.children_changed(p, &[]);
    }
    // This may lay the page out, which has to know of the change by then.
    super::ranges::text_changed(vm, id, change);
    let w = world(vm);
    if let Some(p) = w.doc().parent(id).filter(|p| w.dom.doc.tag(*p) == Some("style")) {
        style_changed(vm, p);
    }
    if world(vm).observing {
        changed(vm, id, None, text_value(&old));
    }
}

fn set_text_content(vm: &mut Vm, id: NodeId, text: &str) -> Res<()> {
    let doc = world(vm).doc();
    if doc.text(id).is_some() || doc.comment(id).is_some() {
        set_text(vm, id, text);
        return Ok(());
    }
    // Frameworks update a single text again and again.
    if let Some(only) = doc.first_child(id).filter(|c| doc.next(*c).is_none() && doc.text(*c).is_some())
        && !world(vm).observing
        && world(vm).wrappers.get(only.0).is_none()
        && !text.is_empty()
    {
        set_text(vm, only, text);
        return Ok(());
    }
    let t = (!text.is_empty()).then(|| world(vm).dom.create_text(text));
    replace_all(vm, id, t)?;
    if world(vm).doc().tag(id) == Some("style") {
        style_changed(vm, id);
    }
    Ok(())
}

/// Puts one node in the place of all children, which counts as one change.
pub fn replace_all(vm: &mut Vm, id: NodeId, new: Option<NodeId>) -> Res<()> {
    if let Some(n) = new.filter(|n| world(vm).doc().parent(*n).is_some()) {
        remove(vm, n);
    }
    if !world(vm).observing {
        clear(vm, id);
        return new.map_or(Ok(()), |n| insert(vm, id, n, None));
    }
    let old: Vec<NodeId> = world(vm).doc().children(id).collect();
    world(vm).observing = false;
    old.iter().for_each(|c| remove(vm, *c));
    let result = new.map_or(Ok(()), |n| insert(vm, id, n, None));
    world(vm).observing = true;
    let added: Vec<NodeId> = world(vm).doc().children(id).collect();
    if !old.is_empty() || !added.is_empty() {
        records(vm, id, &added, &old, (None, None));
    }
    result
}

/// Markup as a fragment. Scripts in it do not run, unless `run`.
pub fn parse(vm: &mut Vm, context: NodeId, src: &str, run: bool) -> NodeId {
    let w = world(vm);
    let doc = w.doc();
    let tag = doc.tag(context).unwrap_or("template");
    let foreign = std::iter::successors(Some(context), |n| doc.parent(*n))
        .filter_map(|n| doc.tag(n))
        .find(|t| matches!(*t, "svg" | "math" | "foreignobject"));
    let context = match foreign {
        Some(t @ ("svg" | "math")) => t.to_string(),
        _ => tag.to_string(),
    };
    let (new, root) = html::parse_fragment(&context, src);
    let to = w.dom.create_fragment();
    w.dom.import(&new, root, to);
    w.note(to, run);
    to
}

/// Quotes what would otherwise be markup.
fn quote(s: &str, in_attribute: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if in_attribute => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

/// The parser writes all names small, but in drawings some have capitals.
pub fn drawing_name(name: &str) -> &str {
    const NAMES: &[&str] = &[
        "viewBox",
        "preserveAspectRatio",
        "gradientUnits",
        "gradientTransform",
        "patternUnits",
        "patternTransform",
        "patternContentUnits",
        "clipPathUnits",
        "maskUnits",
        "maskContentUnits",
        "markerWidth",
        "markerHeight",
        "markerUnits",
        "refX",
        "refY",
        "stdDeviation",
        "textLength",
        "startOffset",
        "pathLength",
        "spreadMethod",
        "linearGradient",
        "radialGradient",
        "clipPath",
        "foreignObject",
        "textPath",
        "feGaussianBlur",
        "feOffset",
        "feBlend",
        "feColorMatrix",
        "feComposite",
        "feFlood",
        "feMerge",
        "feMergeNode",
        "feDropShadow",
        "animateTransform",
        "attributeName",
        "repeatCount",
    ];
    NAMES.iter().find(|n| n.eq_ignore_ascii_case(name)).unwrap_or(&name)
}

pub fn serialize(w: &World, id: NodeId, own: bool, out: &mut String) {
    let doc = w.doc();
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
    ];
    // Without recursion: markup may be nested deeply.
    enum Step {
        Node(NodeId),
        End(NodeId),
    }
    let mut todo = vec![Step::Node(id)];
    let push_children = |todo: &mut Vec<Step>, n: NodeId| {
        let mut c = doc.last_child(w.contents.get(&n).copied().unwrap_or(n));
        while let Some(x) = c {
            todo.push(Step::Node(x));
            c = doc.prev(x);
        }
    };
    while let Some(s) = todo.pop() {
        let n = match s {
            Step::End(n) => {
                out.push_str("</");
                out.push_str(&w.qualified(n));
                out.push('>');
                continue;
            }
            Step::Node(n) => n,
        };
        if let Some(t) = doc.text(n) {
            let raw = doc.parent(n).and_then(|p| doc.tag(p)).is_some_and(|t| {
                matches!(t, "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" | "noscript")
            });
            if raw { out.push_str(t) } else { quote(t, false, out) }
        } else if let Some(Odd::Doctype { name, .. }) = doc.odd(n) {
            out.push_str("<!DOCTYPE ");
            out.push_str(name);
            out.push('>');
        } else if let Some(Odd::Instruction { target }) = doc.odd(n) {
            out.push_str(&format!("<?{target} {}>", doc.comment(n).unwrap_or_default()));
        } else if let Some(t) = doc.comment(n) {
            out.push_str("<!--");
            out.push_str(t);
            out.push_str("-->");
        } else if let Some(tag) = doc.tag(n).filter(|_| own || n != id) {
            out.push('<');
            let svg = w.is_svg(n, tag);
            out.push_str(&w.qualified(n));
            for (k, v) in doc.attrs(n) {
                out.push(' ');
                out.push_str(if svg { drawing_name(k) } else { k });
                out.push_str("=\"");
                quote(v, true, out);
                out.push('"');
            }
            out.push('>');
            if !VOID.contains(&tag) {
                todo.push(Step::End(n));
                push_children(&mut todo, n);
            }
        } else {
            push_children(&mut todo, n);
        }
    }
}

// ---- What the prototypes get ----

macro_rules! walk {
    ($($name:ident $step:expr;)*) => {
        $(fn $name(vm: &mut Vm, c: Call) -> Res {
            let id = this(vm, c)?;
            let f: fn(&Document, NodeId) -> Option<NodeId> = $step;
            let n = f(world(vm).doc(), id);
            Ok(wrap_or_null(vm, n))
        })*

        /// The same without the detour that calls of functions take.
        const WALKS: &[(&str, Quick)] = &[$((stringify!($name), |vm, o| {
            let id = node_of(vm, &Value::Obj(o))?;
            let f: fn(&Document, NodeId) -> Option<NodeId> = $step;
            let n = f(world(vm).doc(), id);
            Some(wrap_or_null(vm, n))
        })),*];
    };
}
/// Which of those below stand behind which property.
const SHORT: &[(&str, &str)] = &[
    ("parentNode", "parent_node"),
    ("parentElement", "parent_element"),
    ("firstChild", "first_child"),
    ("lastChild", "last_child"),
    ("nextSibling", "next_sibling"),
    ("previousSibling", "previous_sibling"),
    ("firstElementChild", "first_element"),
    ("lastElementChild", "last_element"),
    ("nextElementSibling", "next_element"),
    ("previousElementSibling", "previous_element"),
];
walk! {
    parent_node |d, n| d.parent(n);
    parent_element |d, n| d.parent_element(n);
    first_child |d, n| d.first_child(n);
    last_child |d, n| d.last_child(n);
    next_sibling |d, n| d.next(n);
    previous_sibling |d, n| d.prev(n);
    first_element |d, n| d.children(n).find(|c| d.is_element(*c));
    last_element |d, n| d.children(n).filter(|c| d.is_element(*c)).last();
    next_element |d, n| d.next_element(n);
    previous_element |d, n| d.prev_element(n);
    document_element |d, n| d.children(n).find(|c| d.is_element(*c));
    head |d, n| part(d, n, &["head"]);
    body |d, n| part(d, n, &["body", "frameset"]);
}

fn part(d: &Document, n: NodeId, tags: &[&str]) -> Option<NodeId> {
    let html = d.children(n).find(|c| d.is_element(*c))?;
    d.children(html).find(|c| d.tag(*c).is_some_and(|t| tags.contains(&t)))
}

fn node_type(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    let doc = w.doc();
    Ok(Value::Num(match () {
        () if doc.is_element(id) => 1.0,
        () if let Some(o) = doc.odd(id) => match o {
            Odd::Cdata => 4.0,
            Odd::Instruction { .. } => 7.0,
            _ => 10.0,
        },
        () if doc.text(id).is_some() => 3.0,
        () if doc.comment(id).is_some() => 8.0,
        () if id == Document::ROOT || w.documents.contains(&id) => 9.0,
        () => 11.0,
    }))
}

fn node_name(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    let doc = w.doc();
    let name = match doc.tag(id) {
        Some(_) if doc.odd(id).is_some() || !w.xml.is_empty() => {
            let name = w.qualified(id);
            if matches!(w.ns(id), Ns::Html) && w.is_html(id) { name.to_ascii_uppercase() } else { name }
        }
        Some(t) if w.is_svg(id, t) => drawing_name(t).to_string(),
        Some(t) => t.to_ascii_uppercase(),
        None if let Some(o) = doc.odd(id) => match o {
            Odd::Cdata => "#cdata-section".into(),
            Odd::Instruction { target } => target.to_string(),
            Odd::Doctype { name, .. } => name.to_string(),
            Odd::Element { local, .. } => local.to_string(),
        },
        None if doc.text(id).is_some() => "#text".into(),
        None if doc.comment(id).is_some() => "#comment".into(),
        None if id == Document::ROOT || w.documents.contains(&id) => "#document".into(),
        None => "#document-fragment".into(),
    };
    Ok(keyed(vm, &name))
}

/// Names that come up again and again are one string.
fn keyed(vm: &mut Vm, s: &str) -> Value {
    let key = vm.heap.key(s);
    vm.key_value(key)
}

fn local_name(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    let name = match w.doc().odd(id) {
        Some(Odd::Element { local, .. }) => local.to_string(),
        _ => {
            let tag = w.doc().tag(id).unwrap_or_default();
            if w.is_svg(id, tag) { drawing_name(tag) } else { tag }.to_string()
        }
    };
    Ok(keyed(vm, &name))
}

fn namespace(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let ns = world(vm).ns(id);
    Ok(names::uri(&ns).map_or(Value::Null, text_value))
}

fn node_value(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let doc = world(vm).doc();
    let shown = !matches!(doc.odd(id), Some(Odd::Doctype { .. }));
    Ok(doc.text(id).or_else(|| doc.comment(id)).filter(|_| shown).map_or(Value::Null, text_value))
}

fn set_node_value(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let text = or_empty(vm, c)?;
    set_text(vm, id, &text);
    Ok(Value::Undefined)
}

/// The argument as text, with `null` as nothing.
/// A text of which there must be one.
fn needed(vm: &mut Vm, c: Call) -> Res<String> {
    if c.argc == 0 {
        return Err(vm.type_error("1 argument required, but only 0 present."));
    }
    arg_text(vm, c, 0)
}

fn or_empty(vm: &mut Vm, c: Call) -> Res<String> {
    if matches!(vm.arg(c, 0), Value::Null) { Ok(String::new()) } else { arg_text(vm, c, 0) }
}

fn text_content(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    let doc = w.doc();
    if w.is_document(id) || matches!(doc.odd(id), Some(Odd::Doctype { .. })) {
        return Ok(Value::Null);
    }
    Ok(text_value(&match doc.text(id).or_else(|| doc.comment(id)) {
        Some(t) => t.to_string(),
        None => doc.text_content(id),
    }))
}

fn set_text_content_of(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let text = if vm.arg(c, 0).is_nullish() { String::new() } else { arg_text(vm, c, 0)? };
    if !world(vm).is_document(id) {
        set_text_content(vm, id, &text)?;
    }
    Ok(Value::Undefined)
}

fn child_nodes(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    Ok(lists::live(vm, id, What::Nodes, None))
}

fn children(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    Ok(lists::live(vm, id, What::Elements, None))
}

fn child_count(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let doc = world(vm).doc();
    Ok(Value::Num(doc.children(id).filter(|n| doc.is_element(*n)).count() as f64))
}

fn is_connected(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    Ok(Value::Bool(world(vm).is_connected(id)))
}

fn owner_document(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    if w.is_document(id) {
        return Ok(Value::Null);
    }
    let top = w.doc().top(id);
    let owner = if !w.is_document(top) && w.contents.values().any(|c| *c == top) {
        // Patterns belong to a document of their own, in which nothing lives.
        let inert = w.inert.unwrap_or_else(|| w.dom.create_fragment());
        w.inert = Some(inert);
        w.documents.insert(inert);
        inert
    } else {
        w.owner_of(id)
    };
    Ok(wrap(vm, owner))
}

fn has_child_nodes(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    Ok(Value::Bool(world(vm).doc().first_child(id).is_some()))
}

fn append_child(vm: &mut Vm, c: Call) -> Res {
    let (id, child) = (this(vm, c)?, arg_new(vm, c, 0)?);
    insert(vm, id, child, None)?;
    Ok(vm.arg(c, 0))
}

fn insert_before(vm: &mut Vm, c: Call) -> Res {
    let (id, child) = (this(vm, c)?, arg_new(vm, c, 0)?);
    let before = if vm.arg(c, 1).is_nullish() { None } else { Some(arg_node(vm, c, 1)?) };
    insert(vm, id, child, before)?;
    Ok(vm.arg(c, 0))
}

fn remove_child(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let v = vm.arg(c, 0);
    let elsewhere = v.as_obj().is_some_and(|o| is_foreign(vm, o));
    let child = if elsewhere { id } else { arg_node(vm, c, 0)? };
    if world(vm).doc().parent(child) != Some(id) {
        return Err(exception(vm, "NotFoundError", "The node to be removed is not a child of this node."));
    }
    remove(vm, child);
    Ok(vm.arg(c, 0))
}

fn replace_child(vm: &mut Vm, c: Call) -> Res {
    let (id, new, old) = (this(vm, c)?, arg_new(vm, c, 0)?, arg_node(vm, c, 1)?);
    may_put(vm, id, new, None, Some(old))?;
    {
        let doc = world(vm).doc();
        let next = doc.next(old);
        let next = if next == Some(new) { doc.next(new) } else { next };
        remove(vm, old);
        insert(vm, id, new, next)?;
    }
    Ok(vm.arg(c, 1))
}

fn clone_node(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let deep = vm.arg(c, 0).truthy();
    let w = world(vm);
    let copy = if deep { w.dom.clone_tree(id) } else { w.dom.clone_element(id) };
    if w.documents.contains(&id) {
        w.documents.insert(copy);
        if let Some(k) = w.xml.get(&id).cloned() {
            w.xml.insert(copy, k);
        }
    } else if !w.documents.is_empty() {
        let owner = w.owner_of(id);
        if owner != Document::ROOT {
            w.owners.insert(copy, owner);
        }
    }
    // What the user typed goes along.
    if deep || w.doc().is_element(id) {
        let from: Vec<NodeId> = std::iter::once(id).chain(w.doc().descendants(id)).collect();
        let to: Vec<NodeId> = std::iter::once(copy).chain(w.doc().descendants(copy)).collect();
        for (a, b) in from.into_iter().zip(to) {
            if let Some(t) = w.contents.get(&a).copied() {
                let t = w.dom.clone_tree(t);
                w.contents.insert(b, t);
            }
            for name in ["value", "checked"] {
                let state = &w.session.state;
                let v = state.attr(&w.dom.doc, a, name).map(str::to_string);
                if v.as_deref() != w.dom.doc.attr(a, name) {
                    Arc::make_mut(&mut w.session.state).set(b, name, v);
                }
            }
        }
    }
    // What lies in a template is only a pattern; its elements are not alive.
    let w = world(vm);
    let top = w.doc().top(id);
    if !w.contents.values().any(|c| *c == top) {
        created_all(vm, copy);
    }
    Ok(wrap(vm, copy))
}

fn created_all(vm: &mut Vm, id: NodeId) {
    let w = world(vm);
    if w.customs.is_empty() {
        return;
    }
    let doc = w.doc();
    let is_custom = |n: &NodeId| doc.tag(*n).is_some_and(|t| w.customs.contains_key(t));
    let all: Vec<NodeId> = std::iter::once(id).chain(doc.deep(id)).filter(is_custom).collect();
    for n in all {
        let v = wrap(vm, n);
        created(vm, n, &v);
    }
}

/// Brings the custom elements in a new tree to life.
pub fn upgrade_all(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    created_all(vm, id);
    Ok(Value::Undefined)
}

/// Custom elements hear about their birth.
pub fn created(vm: &mut Vm, id: NodeId, v: &Value) {
    let w = world(vm);
    if !w.customs.is_empty() && w.doc().tag(id).is_some_and(|t| w.customs.contains_key(t)) {
        let _ = hook(vm, "customCreated", std::slice::from_ref(v));
    }
}

fn contains(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let v = vm.arg(c, 0);
    let inside = node_of(vm, &v).is_some_and(|n| world(vm).doc().is_inside(n, id));
    Ok(Value::Bool(inside))
}

fn compare_position(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (this(vm, c)?, arg_node(vm, c, 0)?);
    let doc = world(vm).doc();
    Ok(Value::Num(match () {
        () if a == b => 0.0,
        () if doc.top(a) != doc.top(b) => {
            if doc.top(a).0 < doc.top(b).0 {
                37.0
            } else {
                35.0
            }
        }
        () if doc.is_inside(b, a) => 20.0,
        () if doc.is_inside(a, b) => 10.0,
        () => {
            let up = |n: NodeId| std::iter::successors(Some(n), |n| doc.parent(*n)).collect::<Vec<_>>();
            let (pa, pb) = (up(a), up(b));
            let common = pa.iter().rev().zip(pb.iter().rev()).take_while(|(x, y)| x == y).count();
            let (x, y) = (pa[pa.len() - 1 - common], pb[pb.len() - 1 - common]);
            let later = std::iter::successors(doc.next(x), |n| doc.next(*n)).any(|n| n == y);
            if later { 4.0 } else { 2.0 }
        }
    }))
}

fn root_node(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let options = vm.arg(c, 0);
    let composed = match options.as_obj() {
        Some(o) => {
            let key = vm.heap.key("composed");
            vm.get(o, key)?.truthy()
        }
        None => false,
    };
    let doc = world(vm).doc();
    let top = if composed { doc.upwards(id).last().unwrap_or(id) } else { doc.top(id) };
    Ok(wrap(vm, top))
}

fn normalize(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let doc = world(vm).doc();
    let texts: Vec<NodeId> = doc.descendants(id).filter(|n| doc.text(*n).is_some()).collect();
    for t in texts.into_iter().rev() {
        let doc = world(vm).doc();
        let own = doc.text(t).unwrap_or_default().to_string();
        if own.is_empty() {
            remove(vm, t);
        } else if let Some(p) = doc.prev(t)
            && let Some(before) = doc.text(p)
        {
            let joined = format!("{before}{own}");
            set_text(vm, p, &joined);
            remove(vm, t);
        }
    }
    Ok(Value::Undefined)
}

/// Names of attributes are the same in every notation.
fn arg_name(vm: &mut Vm, c: Call) -> Res<String> {
    let name = arg_text(vm, c, 0)?;
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return Ok(name);
    }
    let v = vm.this(c);
    let exact = node_of(vm, &v).is_some_and(|n| {
        let w = world(vm);
        w.doc().is_element(n) && !w.is_html(n)
    });
    Ok(if exact { name } else { name.to_ascii_lowercase() })
}

fn get_attribute(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (this(vm, c)?, arg_name(vm, c)?);
    Ok(world(vm).doc().attr(id, &name).map_or(Value::Null, text_value))
}

fn set_attribute(vm: &mut Vm, c: Call) -> Res {
    let (id, name, value) = (this(vm, c)?, arg_name(vm, c)?, arg_text(vm, c, 1)?);
    if !names::is_attribute_name(&name) {
        return Err(exception(vm, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    set_attr(vm, id, &name, Some(&value));
    Ok(Value::Undefined)
}

fn remove_attribute(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (this(vm, c)?, arg_name(vm, c)?);
    if world(vm).doc().attr(id, &name).is_some() {
        set_attr(vm, id, &name, None);
    }
    Ok(Value::Undefined)
}

fn has_attribute(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (this(vm, c)?, arg_name(vm, c)?);
    Ok(Value::Bool(world(vm).doc().attr(id, &name).is_some()))
}

fn attribute_names(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let w = world(vm);
    let svg = w.doc().attrs(id).next().is_some() && matches!(w.ns(id), Ns::Svg);
    let names = w.doc().attrs(id).map(|(n, _)| text_value(if svg { drawing_name(n) } else { n })).collect();
    Ok(Value::Obj(vm.new_array(names)))
}

macro_rules! reflected {
    ($($get:ident $set:ident $name:literal;)*) => {
        $(fn $get(vm: &mut Vm, c: Call) -> Res {
            let id = this(vm, c)?;
            Ok(text_value(world(vm).doc().attr(id, $name).unwrap_or_default()))
        }
        fn $set(vm: &mut Vm, c: Call) -> Res {
            let (id, v) = (this(vm, c)?, arg_text(vm, c, 0)?);
            set_attr(vm, id, $name, Some(&v));
            Ok(Value::Undefined)
        })*
    };
}
reflected! {
    get_id set_id "id";
    get_class set_class "class";
}

/// Without the space around, but not that of an escape at the end.
fn trimmed(s: &str) -> &str {
    let space = [' ', '\t', '\n', '\r', '\x0C'];
    let start = s.trim_start_matches(space);
    let end = start.trim_end_matches(space);
    let escaped = end.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1;
    if escaped { &start[..(end.len() + 1).min(start.len())] } else { end }
}

fn bad_selector(vm: &mut Vm, s: &str) -> Value {
    exception(vm, "SyntaxError", &format!("'{s}' is not a valid selector."))
}

fn query_selector(vm: &mut Vm, c: Call) -> Res {
    let (id, s) = (this(vm, c)?, needed(vm, c)?);
    match world(vm).select(id, trimmed(&s), true) {
        Some(l) => Ok(wrap_or_null(vm, l.first().copied())),
        None => Err(bad_selector(vm, &s)),
    }
}

fn query_selector_all(vm: &mut Vm, c: Call) -> Res {
    let (id, s) = (this(vm, c)?, needed(vm, c)?);
    match world(vm).select(id, trimmed(&s), false) {
        Some(l) => Ok(list(vm, &l, false)),
        None => Err(bad_selector(vm, &s)),
    }
}

fn matches(vm: &mut Vm, c: Call) -> Res {
    let (id, s) = (this(vm, c)?, needed(vm, c)?);
    let w = world(vm);
    let Some(l) = w.selector(trimmed(&s)) else { return Err(bad_selector(vm, &s)) };
    let state = &w.session.state;
    Ok(Value::Bool(l.iter().any(|s| s.pseudo.is_none() && s.matches(w.doc(), id, state))))
}

fn closest(vm: &mut Vm, c: Call) -> Res {
    let (id, s) = (this(vm, c)?, needed(vm, c)?);
    let w = world(vm);
    let Some(l) = w.selector(trimmed(&s)) else { return Err(bad_selector(vm, &s)) };
    let (doc, state) = (w.doc(), &w.session.state);
    let found = std::iter::successors(Some(id), |n| doc.parent_element(*n))
        .find(|n| l.iter().any(|s| s.pseudo.is_none() && s.matches(doc, *n, state)));
    Ok(wrap_or_null(vm, found))
}

fn by_tag(vm: &mut Vm, c: Call) -> Res {
    let (id, tag) = (this(vm, c)?, needed(vm, c)?);
    let w = world(vm);
    let small = tag.to_ascii_lowercase();
    // Names with capitals or prefixes only matter where there may be some.
    if tag != "*" && (w.doc().has_odd() || !w.xml.is_empty()) {
        return Ok(lists::live(vm, id, What::Named(None, tag.into()), None));
    }
    Ok(lists::live(vm, id, What::Tag(small.into()), None))
}

fn by_class(vm: &mut Vm, c: Call) -> Res {
    let (id, names) = (this(vm, c)?, arg_text(vm, c, 0)?);
    Ok(lists::live(vm, id, What::Class(names.into()), None))
}

fn by_id(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (this(vm, c)?, arg_text(vm, c, 0)?);
    let w = world(vm);
    let found = if id == Document::ROOT {
        w.by_id(&name)
    } else {
        w.doc().descendants(id).find(|n| w.doc().attr(*n, "id") == Some(&name))
    };
    Ok(wrap_or_null(vm, found))
}

fn inner_html(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let mut s = String::new();
    serialize(world(vm), id, false, &mut s);
    Ok(text_value(&s))
}

fn set_inner_html(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let src = or_empty(vm, c)?;
    let w = world(vm);
    let tag = w.doc().tag(id).unwrap_or_default().to_string();
    if matches!(tag.as_str(), "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript") {
        return set_text_content(vm, id, &src).map(|()| Value::Undefined);
    }
    let to = if tag == "template" { w.content(id) } else { id };
    let new = match () {
        () if src.is_empty() => None,
        () if src.contains(['<', '&']) => Some(parse(vm, id, &src, false)),
        () => Some(world(vm).dom.create_text(&src)),
    };
    replace_all(vm, to, new)?;
    if new.is_some() && to == id && !world(vm).is_connected(id) {
        // Custom elements do not wait until they are in the page.
        created_all(vm, id);
    }
    Ok(Value::Undefined)
}

fn outer_html(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let mut s = String::new();
    serialize(world(vm), id, true, &mut s);
    Ok(text_value(&s))
}

fn set_outer_html(vm: &mut Vm, c: Call) -> Res {
    let id = this(vm, c)?;
    let src = or_empty(vm, c)?;
    if let Some(p) = world(vm).doc().parent(id) {
        let f = parse(vm, p, &src, false);
        insert(vm, p, f, Some(id))?;
        remove(vm, id);
    }
    Ok(Value::Undefined)
}

pub fn create(vm: &mut Vm, tag: &str) -> NodeId {
    world(vm).dom.create_element(tag, &[])
}

/// The document whose method is called.
fn owner(vm: &mut Vm, c: Call) -> NodeId {
    let v = vm.this(c);
    node_of(vm, &v).filter(|n| world(vm).is_document(*n)).unwrap_or(Document::ROOT)
}

fn create_element(vm: &mut Vm, c: Call) -> Res {
    let (owner, name) = (owner(vm, c), arg_text(vm, c, 0)?);
    names::create(vm, owner, &name)
}

fn create_element_ns(vm: &mut Vm, c: Call) -> Res {
    let owner = owner(vm, c);
    let ns = if vm.arg(c, 0).is_nullish() { String::new() } else { arg_text(vm, c, 0)? };
    let name = arg_text(vm, c, 1)?;
    names::create_ns(vm, owner, &ns, &name)
}

/// A new node of a document.
pub fn made(vm: &mut Vm, id: NodeId, owner: NodeId) -> Res {
    if owner != Document::ROOT {
        world(vm).owners.insert(id, owner);
    }
    Ok(wrap(vm, id))
}

fn create_text(vm: &mut Vm, c: Call) -> Res {
    let (owner, text) = (owner(vm, c), arg_text(vm, c, 0)?);
    let id = world(vm).dom.create_text(&text);
    made(vm, id, owner)
}

fn create_comment(vm: &mut Vm, c: Call) -> Res {
    let (owner, text) = (owner(vm, c), arg_text(vm, c, 0)?);
    let id = world(vm).dom.create_comment(&text);
    made(vm, id, owner)
}

fn create_fragment(vm: &mut Vm, c: Call) -> Res {
    let owner = owner(vm, c);
    let id = world(vm).dom.create_fragment();
    made(vm, id, owner)
}

fn base_uri(vm: &mut Vm, c: Call) -> Res {
    this(vm, c)?;
    let w = world(vm);
    let s = w.base().to_string();
    Ok(text_value(&s))
}

type Entry = (&'static str, Native, Option<Native>);

/// Puts the fast parts on the prototypes that the prelude made.
pub fn install(vm: &mut Vm, c: Call) -> Res {
    let node: &[Entry] = &[
        ("nodeType", node_type, None),
        ("nodeName", node_name, None),
        ("nodeValue", node_value, Some(set_node_value)),
        ("textContent", text_content, Some(set_text_content_of)),
        ("parentNode", parent_node, None),
        ("parentElement", parent_element, None),
        ("firstChild", first_child, None),
        ("lastChild", last_child, None),
        ("nextSibling", next_sibling, None),
        ("previousSibling", previous_sibling, None),
        ("childNodes", child_nodes, None),
        ("isConnected", is_connected, None),
        ("ownerDocument", owner_document, None),
        ("baseURI", base_uri, None),
    ];
    let element: &[Entry] = &[
        ("tagName", node_name, None),
        ("localName", local_name, None),
        ("namespaceURI", namespace, None),
        ("id", get_id, Some(set_id)),
        ("className", get_class, Some(set_class)),
        ("innerHTML", inner_html, Some(set_inner_html)),
        ("outerHTML", outer_html, Some(set_outer_html)),
        ("nextElementSibling", next_element, None),
        ("previousElementSibling", previous_element, None),
    ];
    let document: &[Entry] =
        &[("documentElement", document_element, None), ("head", head, None), ("body", body, Some(set_body))];
    let parent: &[Entry] = &[
        ("children", children, None),
        ("childElementCount", child_count, None),
        ("firstElementChild", first_element, None),
        ("lastElementChild", last_element, None),
    ];
    let node_methods: &[(&str, u32, Native)] = &[
        ("hasChildNodes", 0, has_child_nodes),
        ("appendChild", 1, append_child),
        ("insertBefore", 2, insert_before),
        ("removeChild", 1, remove_child),
        ("replaceChild", 2, replace_child),
        ("cloneNode", 0, clone_node),
        ("contains", 1, contains),
        ("compareDocumentPosition", 1, compare_position),
        ("getRootNode", 0, root_node),
        ("normalize", 0, normalize),
    ];
    let element_methods: &[(&str, u32, Native)] = &[
        ("getAttribute", 1, get_attribute),
        ("setAttribute", 2, set_attribute),
        ("removeAttribute", 1, remove_attribute),
        ("hasAttribute", 1, has_attribute),
        ("getAttributeNames", 0, attribute_names),
        ("matches", 1, matches),
        ("closest", 1, closest),
    ];
    let parent_methods: &[(&str, u32, Native)] = &[
        ("querySelector", 1, query_selector),
        ("querySelectorAll", 1, query_selector_all),
        ("getElementsByTagName", 1, by_tag),
        ("getElementsByClassName", 1, by_class),
    ];
    let document_methods: &[(&str, u32, Native)] = &[
        ("getElementById", 1, by_id),
        ("createElement", 1, create_element),
        ("createElementNS", 2, create_element_ns),
        ("createTextNode", 1, create_text),
        ("createComment", 1, create_comment),
        ("createDocumentFragment", 0, create_fragment),
    ];
    world(vm).node_proto = vm.arg(c, 0).as_obj();
    let proto = |vm: &mut Vm, i: usize, entries: &[&[Entry]], methods: &[&[(&str, u32, Native)]]| {
        let Value::Obj(o) = vm.arg(c, i) else { return };
        for (name, get, set) in entries.iter().copied().flatten() {
            let key = vm.heap.key(name);
            vm.accessor(o, key, name, *get, *set);
            if let Some((_, q)) = SHORT.iter().find(|s| s.0 == *name).and_then(|s| WALKS.iter().find(|w| w.0 == s.1)) {
                vm.quicken(o, name, *q);
            }
            match *name {
                "childNodes" => vm.quicken(o, name, lists::NODES),
                "children" => vm.quicken(o, name, lists::ELEMENTS),
                _ => {}
            }
        }
        methods.iter().for_each(|m| vm.methods(o, m));
    };
    proto(vm, 0, &[node], &[node_methods]);
    proto(vm, 1, &[element, parent], &[element_methods, parent_methods]);
    proto(vm, 2, &[document, parent], &[document_methods, parent_methods]);
    proto(vm, 3, &[parent], &[parent_methods, &document_methods[..1]]);
    if let Value::Obj(tags) = vm.arg(c, 4) {
        for key in vm.enumerable_names(tags)? {
            let name = vm.key_value(key);
            let (name, v) = (vm.display(&name), vm.get(tags, key)?);
            if let Some(o) = v.as_obj() {
                world(vm).protos.insert(name.into(), o);
            }
        }
    }
    proto(vm, 5, &[&[("innerHTML", inner_html, Some(set_inner_html))]], &[]);
    // The document is older than its class.
    let document = wrap(vm, Document::ROOT);
    let proto = world(vm).protos.get("#document").copied();
    if let Value::Obj(o) = document {
        vm.heap.set_proto(o, proto);
    }
    Ok(Value::Undefined)
}

fn set_body(vm: &mut Vm, c: Call) -> Res {
    let (id, new) = (this(vm, c)?, arg_new(vm, c, 0)?);
    let old = part(world(vm).doc(), id, &["body", "frameset"]);
    if let Some(old) = old.filter(|o| *o != new)
        && let Some(html) = world(vm).doc().parent(old)
    {
        insert(vm, html, new, Some(old))?;
        remove(vm, old);
    }
    Ok(Value::Undefined)
}

/// `form.name` finds the field with that name.
pub static FORM: HostClass = HostClass {
    name: "Form",
    get: Some(|vm, o, key| vm.at_home(o, |vm| form_field(vm, o, key))),
    set: None,
    delete: None,
    keys: None,
    list: None,
};

fn form_field(vm: &mut Vm, o: Obj, key: Key) -> Res<Option<Value>> {
    if vm.is_symbol(key) || inherited(vm, o, key) {
        return Ok(None);
    }
    let receiver = vm.receiver.clone();
    let Some(form) = node_of(vm, &receiver) else { return Ok(None) };
    let name = vm.key_value(key);
    let name = vm.display(&name);
    let w = world(vm);
    let all: Vec<NodeId> = w.controls(form);
    let doc = w.doc();
    let named = |n: &NodeId| doc.attr(*n, "name") == Some(&name) || doc.attr(*n, "id") == Some(&name);
    let found: Vec<NodeId> = if let Some(i) = key.as_index() {
        all.get(i as usize).copied().into_iter().collect()
    } else {
        all.into_iter().filter(named).collect()
    };
    Ok(match found[..] {
        [] => None,
        [n] => Some(wrap(vm, n)),
        _ => Some(list(vm, &found, false)),
    })
}

/// Whether the prototypes above have it, which then goes first.
pub fn inherited(vm: &Vm, o: Obj, key: Key) -> bool {
    let mut at = vm.heap.proto(o);
    while let Some(p) = at {
        if vm.heap.has(p, key) {
            return true;
        }
        at = vm.heap.proto(p);
    }
    false
}

/// Elements with an `id` are variables, unless there is one by that name.
pub static NAMED: HostClass = HostClass {
    name: "Named",
    get: Some(|vm, o, key| vm.at_home(o, |vm| named(vm, o, key))),
    set: None,
    delete: None,
    keys: None,
    list: None,
};

fn named(vm: &mut Vm, o: Obj, key: Key) -> Res<Option<Value>> {
    if vm.is_symbol(key) || inherited(vm, o, key) {
        return Ok(None);
    }
    if let Some(i) = key.as_index() {
        return Ok(super::frames::by_key(vm, Some(i), ""));
    }
    let name = vm.key_value(key);
    let name = vm.display(&name);
    if let Some(w) = super::frames::by_key(vm, None, &name) {
        return Ok(Some(w));
    }
    let found = world(vm).by_id(&name);
    Ok(found.map(|n| wrap(vm, n)))
}

/// Puts an object with special properties between `o` and its prototype.
pub fn slip_in(vm: &mut Vm, o: Obj, class: &'static HostClass) {
    let above = vm.heap.proto(o);
    let between = vm.alloc(above, Kind::Host(class, here(vm, 0)));
    vm.heap.set_proto(o, Some(between));
}

// ---- Shadow trees ----

pub fn attach_shadow(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let delegates = vm.arg(c, 1).truthy();
    let w = world(vm);
    if let Some(root) = w.doc().shadow_root(id) {
        return Ok(wrap(vm, root));
    }
    let root = w.dom.attach_shadow(id);
    if delegates {
        w.dom.edit().delegates.insert(root);
    }
    w.touch(id);
    // What was shown so far is gone, unless there will be slots for it.
    w.dirty.trees.insert(id);
    w.dirty.moved = true;
    w.touched.insert(id);
    Ok(wrap(vm, root))
}

pub fn shadow_root(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let root = world(vm).doc().shadow_root(id);
    Ok(wrap_or_null(vm, root))
}

pub fn delegates_focus(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    Ok(Value::Bool(world(vm).doc().delegates.contains(&id)))
}

pub fn host_of(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let host = world(vm).doc().host(id);
    Ok(wrap_or_null(vm, host))
}

pub fn has_shadows(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(world(vm).doc().has_shadows()))
}

pub fn slot_of(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let slot = crate::flat::slot_for(world(vm).doc(), id);
    Ok(wrap_or_null(vm, slot))
}

pub fn assigned(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let all = crate::flat::assigned(world(vm).doc(), id);
    let all = all.into_iter().map(|n| wrap(vm, n)).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

/// Slots of the hosts that changed since the last call.
pub fn changed_slots(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    w.slots_told = false;
    let hosts = std::mem::take(&mut w.slotted);
    let doc = w.doc();
    let roots = hosts.into_iter().filter_map(|h| doc.shadow_root(h));
    let slots: Vec<NodeId> = roots.flat_map(|r| doc.descendants(r)).filter(|n| doc.tag(*n) == Some("slot")).collect();
    let all = slots.into_iter().map(|n| wrap(vm, n)).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

/// Elements of the page with this name, also in shadow trees.
pub fn deep_tags(vm: &mut Vm, c: Call) -> Res {
    let (root, name) = (arg_node(vm, c, 0)?, arg_text(vm, c, 1)?);
    // Pages with many elements of their own ask this for each of them, and
    // most often there is none yet.
    let w = world(vm);
    let now = (w.dom.moves(), w.doc().len());
    if w.tags.as_ref().is_none_or(|t| t.0 != now) {
        let doc = w.doc();
        let all = (0..doc.len() as u32).filter_map(|n| doc.tag(NodeId(n)));
        let mut tags = crate::fast::HashSet::default();
        for t in all {
            if !tags.contains(t) {
                tags.insert(t.into());
            }
        }
        w.tags = Some((now, tags));
    }
    if w.tags.as_ref().is_some_and(|t| !t.1.contains(&*name)) {
        return Ok(Value::Obj(vm.new_array(Vec::new())));
    }
    let doc = w.doc();
    let f = Finder::new(doc, Mark::Tag(&name));
    let all: Vec<NodeId> = if doc.has_shadows() {
        doc.deep(root).into_iter().filter(|n| f.has(*n)).collect()
    } else {
        doc.descendants(root).filter(|n| f.has(*n)).collect()
    };
    let all = all.into_iter().map(|n| wrap(vm, n)).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

pub fn declare_shadows(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let w = world(vm);
    // What templates hold is kept somewhere else; the tree builder looks inside.
    let doc = w.doc();
    let declares = |n: &NodeId| doc.tag(*n) == Some("template") && doc.attr(*n, "shadowrootmode").is_some();
    let mut all: Vec<NodeId> = doc.descendants(id).filter(declares).collect();
    let mut i = 0;
    while let Some(t) = all.get(i).copied() {
        i += 1;
        let Some(content) = w.contents.remove(&t) else { continue };
        while let Some(c) = w.doc().first_child(content) {
            w.dom.insert(t, c, None);
        }
        let doc = w.doc();
        let declares = |n: &NodeId| doc.tag(*n) == Some("template") && doc.attr(*n, "shadowrootmode").is_some();
        all.extend(doc.descendants(t).filter(declares));
    }
    w.dom.declared_shadows(id);
    Ok(Value::Undefined)
}

pub fn put(vm: &mut Vm, o: Obj, name: &str, v: Value) {
    let key = vm.heap.key(name);
    vm.heap.put(o, key, v, Flags::ALL);
}
