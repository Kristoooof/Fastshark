//! Lists of nodes that follow the document: `childNodes`, `children`,
//! `getElementsByTagName` and the like. Each is made once, and collects its
//! nodes again only after something changed that matters to it.

use super::names;
use super::nodes::{self, arg_text, node_of, wrap};
use super::{World, world};
use crate::css::selector;
use crate::dom::{Finder, Mark, NodeId, Ns};
use crate::fast::HashMap;
use fastshark_js::heap::Flags;
use fastshark_js::object::{HostClass, HostList, Kind, Quick, Res};
use fastshark_js::value::{Key, Obj, Value};
use fastshark_js::vm::{Call, Vm};
use std::rc::Rc;

pub static LIST: HostClass = HostClass {
    name: "List",
    get: Some(|vm, o, key| vm.at_home(o, |vm| get(vm, o, key))),
    set: Some(|vm, o, key, v| vm.at_home(o, |vm| set(vm, o, key, v))),
    delete: None,
    keys: Some(|vm, o| vm.at_home(o, |vm| keys(vm, o))),
    list: Some(HostList {
        item: |vm, o, i| vm.at_home(o, |vm| item(vm, o, i)),
        length: |vm, o| vm.at_home(o, |vm| length(vm, o)),
    }),
};

/// What is in a list.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum What {
    Nodes,
    Elements,
    Tag(Rc<str>),
    /// A namespace, if it matters, and a name.
    Named(Option<Rc<str>>, Rc<str>),
    Class(Rc<str>),
    /// What a selector finds.
    Matching(Rc<str>),
    /// The fields of a form.
    Controls,
}

struct Live {
    object: Obj,
    root: NodeId,
    what: What,
    /// The state of the document that `items` are from; 0 for none.
    from: u64,
    items: Vec<NodeId>,
}

#[derive(Default)]
pub struct Lists {
    all: Vec<Option<Live>>,
    free: Vec<usize>,
    by_what: HashMap<(NodeId, What), usize>,
    /// The property by which a list keeps its nodes alive.
    root_key: Option<Key>,
}

impl Lists {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Forgets lists nobody has any more, and what others can find again.
    pub fn clean(&mut self, is_live: impl Fn(Obj) -> bool) {
        for (i, l) in self.all.iter_mut().enumerate() {
            match l {
                Some(live) if is_live(live.object) => (live.from, live.items) = (0, Vec::new()),
                Some(live) => {
                    self.by_what.remove(&(live.root, live.what.clone()));
                    self.free.push(i);
                    *l = None;
                }
                None => {}
            }
        }
    }
}

/// The list of `what` below `root`; always the same one.
pub fn live(vm: &mut Vm, root: NodeId, what: What, proto: Option<Obj>) -> Value {
    let key = (root, what);
    let l = &world(vm).live;
    if let Some(l) = l.by_what.get(&key).and_then(|i| l.all[*i].as_ref()) {
        return Value::Obj(l.object);
    }
    let elements = !matches!(key.1, What::Nodes);
    let proto = proto.or(world(vm).lists[usize::from(elements)]);
    let root_key = match world(vm).live.root_key {
        Some(k) => k,
        None => {
            let k = vm.private_key("root");
            world(vm).live.root_key = Some(k);
            k
        }
    };
    let l = &mut world(vm).live;
    let at = l.free.pop().unwrap_or_else(|| {
        l.all.push(None);
        l.all.len() - 1
    });
    let object = vm.alloc(proto, Kind::Host(&LIST, nodes::here(vm, at as u32)));
    vm.heap.keep(object);
    let l = &mut world(vm).live;
    l.all[at] = Some(Live { object, root, what: key.1.clone(), from: 0, items: Vec::new() });
    l.by_what.insert(key, at);
    let out = vm.keep(Value::Obj(object));
    let node = wrap(vm, root);
    vm.heap.put(object, root_key, node, Flags::NONE);
    out
}

impl World {
    /// The number that changes whenever such a list may.
    fn state_for(&self, what: &What) -> u64 {
        1 + match what {
            What::Nodes | What::Elements | What::Tag(_) | What::Named(..) => self.dom.moves(),
            What::Class(_) => self.dom.moves() + self.dom.classes(),
            What::Matching(_) | What::Controls => self.dom.changes(),
        }
    }

    fn collect_for(&mut self, root: NodeId, what: &What) -> Vec<NodeId> {
        let doc = self.doc();
        // Most elements have quite another name, and to find out exactly what
        // they are called takes much longer.
        let may_be = |n: NodeId, name: &str| {
            doc.is_element(n) && (doc.odd(n).is_some() || doc.tag(n).is_some_and(|t| t.eq_ignore_ascii_case(name)))
        };
        match what {
            What::Nodes => doc.children(root).collect(),
            What::Elements => doc.children(root).filter(|n| doc.is_element(*n)).collect(),
            What::Tag(tag) if &**tag == "*" => doc.descendants(root).filter(|n| doc.is_element(*n)).collect(),
            What::Named(None, name) => {
                let small = name.to_ascii_lowercase();
                let html = !self.is_xml(self.owner_of(root));
                let is_it = |n: &NodeId| {
                    let own = self.qualified(*n);
                    if html && matches!(self.ns(*n), Ns::Html) { own == small } else { own == **name }
                };
                doc.descendants(root).filter(|n| may_be(*n, &small) && is_it(n)).collect()
            }
            What::Named(Some(ns), name) => {
                let is_it = |n: &NodeId| {
                    let own = self.qualified(*n);
                    let local = own.split_once(':').map_or(own.as_str(), |p| p.1);
                    (&**name == "*" || local == &**name)
                        && (&**ns == "*" || names::uri(&self.ns(*n)).unwrap_or_default() == &**ns)
                };
                doc.descendants(root).filter(|n| (&**name == "*" || may_be(*n, name)) && is_it(n)).collect()
            }
            What::Tag(tag) => {
                let f = Finder::new(doc, Mark::Tag(tag));
                doc.descendants(root).filter(|n| f.has(*n)).collect()
            }
            What::Class(names) => {
                let names: Vec<&str> = names.split_ascii_whitespace().collect();
                let Some(first) = names.first() else { return Vec::new() };
                let f = Finder::new(doc, Mark::Class(first));
                let has = |n: &NodeId| {
                    f.has(*n)
                        && (names.len() == 1
                            || doc.attr(*n, "class").is_some_and(|c| names.iter().all(|x| selector::has_class(c, x))))
                };
                doc.descendants(root).filter(has).collect()
            }
            What::Matching(text) => self.select(root, text, false).unwrap_or_default(),
            What::Controls => self.controls(root),
        }
    }

    /// A child has just been taken away, and nothing else has changed. A loop
    /// that empties an element needs no new list every time.
    pub fn left(&mut self, parent: NodeId, child: NodeId) {
        let now = self.dom.moves() + 1;
        let l = &mut self.live;
        let Some(l) = l.by_what.get(&(parent, What::Nodes)).and_then(|i| l.all[*i].as_mut()) else { return };
        if l.from + 1 != now {
            return;
        }
        if l.items.last() == Some(&child) {
            l.items.pop();
        } else if l.items.first() == Some(&child) {
            l.items.remove(0);
        } else {
            return;
        }
        l.from = now;
    }

    /// The nodes of a list as they are now.
    fn listed(&mut self, at: usize) -> &[NodeId] {
        let Some(Some(l)) = self.live.all.get(at) else { return &[] };
        let now = self.state_for(&l.what);
        if l.from != now {
            let (root, what) = (l.root, l.what.clone());
            let items = self.collect_for(root, &what);
            if let Some(l) = &mut self.live.all[at] {
                (l.from, l.items) = (now, items);
            }
        }
        self.live.all[at].as_ref().map_or(&[], |l| &l.items)
    }
}

fn place(vm: &Vm, o: Obj) -> usize {
    if let Kind::Host(_, at) = vm.heap.kind(o) { *at as u32 as usize } else { usize::MAX }
}

/// The short way to `childNodes` and `children`.
pub const NODES: Quick = |vm, o| Some(live(vm, node_of(vm, &Value::Obj(o))?, What::Nodes, None));
pub const ELEMENTS: Quick = |vm, o| Some(live(vm, node_of(vm, &Value::Obj(o))?, What::Elements, None));

fn item(vm: &mut Vm, o: Obj, i: u32) -> Option<Value> {
    let at = place(vm, o);
    let w = world(vm);
    if i == 0
        && let Some(Some(Live { what: What::Nodes, root, .. })) = w.live.all.get(at)
    {
        // Whoever empties an element asks for the first one every time.
        let first = w.doc().first_child(*root);
        return first.map(|n| wrap(vm, n));
    }
    let found = w.listed(at).get(i as usize).copied();
    found.map(|n| wrap(vm, n))
}

fn length(vm: &mut Vm, o: Obj) -> usize {
    let at = place(vm, o);
    world(vm).listed(at).len()
}

fn keys(vm: &mut Vm, o: Obj) -> Vec<Key> {
    let at = place(vm, o);
    let n = world(vm).listed(at).len();
    (0..n).map(|i| vm.index_key(i)).collect()
}

/// Only the options of a field can be made more or fewer.
fn set(vm: &mut Vm, o: Obj, key: Key, v: &Value) -> Res<bool> {
    if key != fastshark_js::realm::k::LENGTH {
        return Ok(false);
    }
    super::hook(vm, "listSized", &[Value::Obj(o), v.clone()])?;
    Ok(true)
}

fn get(vm: &mut Vm, o: Obj, key: Key) -> Res<Option<Value>> {
    let at = place(vm, o);
    if let Some(i) = key.as_index() {
        return Ok(item(vm, o, i));
    }
    if key == fastshark_js::realm::k::LENGTH {
        return Ok(Some(Value::Num(length(vm, o) as f64)));
    }
    let w = world(vm);
    if matches!(w.live.all.get(at), None | Some(None | Some(Live { what: What::Nodes, .. })))
        || vm.is_symbol(key)
        || world(vm).live.root_key == Some(key)
        || nodes::inherited(vm, o, key)
    {
        return Ok(None);
    }
    let name = vm.key_value(key);
    let name = vm.display(&name);
    if name.is_empty() {
        return Ok(None);
    }
    let w = world(vm);
    let all = w.listed(at).to_vec();
    let doc = w.doc();
    let mut named =
        all.into_iter().filter(|n| doc.attr(*n, "id") == Some(&name) || doc.attr(*n, "name") == Some(&name));
    let Some(first) = named.next() else { return Ok(None) };
    let more: Vec<NodeId> = named.collect();
    let is_form = matches!(&w.live.all[at], Some(Live { what: What::Controls, .. }));
    if more.is_empty() || !is_form {
        return Ok(Some(wrap(vm, first)));
    }
    // Buttons of which one is chosen.
    let all: Vec<NodeId> = std::iter::once(first).chain(more).collect();
    let l = nodes::list(vm, &all, false);
    if let (Some(l), Some(p)) = (l.as_obj(), world(vm).lists[2]) {
        vm.heap.set_proto(l, Some(p));
    }
    Ok(Some(l))
}

/// `(root, namespace, local name)`: `getElementsByTagNameNS`
pub fn by_names(vm: &mut Vm, c: Call) -> Res {
    let root = vm.arg(c, 0);
    let Some(root) = node_of(vm, &root) else { return Ok(Value::Undefined) };
    let (ns, name) = (arg_text(vm, c, 1)?, arg_text(vm, c, 2)?);
    Ok(live(vm, root, What::Named(Some(ns.into()), name.into()), None))
}

/// `$.live(root, selector, prototype)`; without a selector the fields
/// of a form, with an empty one all children.
pub fn make(vm: &mut Vm, c: Call) -> Res {
    let root = vm.arg(c, 0);
    let Some(root) = node_of(vm, &root) else { return Ok(Value::Undefined) };
    let what = match vm.arg(c, 1) {
        Value::Undefined | Value::Null => What::Controls,
        Value::Str(s) if s.is_empty() => What::Elements,
        _ => What::Matching(arg_text(vm, c, 1)?.into()),
    };
    let proto = vm.arg(c, 2).as_obj();
    Ok(live(vm, root, what, proto))
}
