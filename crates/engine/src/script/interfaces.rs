//! The last touch on what `prelude.js` has made: the form that the standard
//! asks for (Web IDL). Members can be listed, functions tell how many arguments
//! they need, and classes come from each other.

use crate::fast::{HashMap, HashSet};
use fastshark_js::object::{Kind, Res};
use fastshark_js::realm::k;
use fastshark_js::value::{Key, Obj, Value};
use fastshark_js::vm::{Call, Vm};
use std::sync::LazyLock;

/// For some functions the number cannot be seen from how they are written. No
/// name stands for the class itself.
static ARITY: LazyLock<HashMap<&str, &str>> =
    LazyLock::new(|| include_str!("arity.txt").lines().filter_map(|l| l.split_once(' ')).collect());

/// The names that belong to the language itself.
pub fn known(vm: &Vm, global: Obj) -> HashSet<Key> {
    vm.heap.keys(global).into_iter().map(|k| k.0).collect()
}

pub fn finish(vm: &mut Vm, global: Obj, before: &HashSet<Key>) {
    let mut own = HashSet::default();
    for (key, _) in vm.heap.keys(global) {
        if !before.contains(&key) && !vm.is_symbol(key) && !one(vm, global, key) {
            own.insert(key);
        }
    }
    vm.heap.list_members(global, |_, key| own.contains(&key));
}

/// Functions of a class only work with its objects.
fn belongs(vm: &mut Vm, proto: Obj, key: Key) {
    let Some(s) = vm.heap.find(proto, key).filter(|_| key != k::CONSTRUCTOR) else { return };
    let all = match s.value {
        Value::Accessor(g, s) => [g.map(|f| f.obj()), s.map(|f| f.obj())],
        v => [v.as_obj(), None],
    };
    all.into_iter().flatten().for_each(|f| vm.belongs(f, proto));
}

/// Finishes one property. Returns false if that is not an interface.
fn one(vm: &mut Vm, o: Obj, key: Key) -> bool {
    let name = vm.heap.atoms.text(key).to_text();
    if !name.starts_with(|c: char| c.is_ascii_uppercase()) && name != "webkitURL" {
        let value = vm.heap.find(o, key).and_then(|s| s.value.as_obj());
        if let Some(n) = ARITY.get("window").and_then(|all| arity(all, &name))
            && let Some(f) = value.filter(|_| o == vm.global)
        {
            vm.set_arity(f, n);
        }
        return false;
    }
    let Some(class) = vm.heap.find(o, key).and_then(|s| s.value.as_obj()) else { return true };
    let Some(proto) = own_object(vm, class, k::PROTOTYPE) else { return true };
    vm.list_members(class);
    for (key, _) in vm.heap.keys(proto) {
        if !vm.is_symbol(key) {
            belongs(vm, proto, key);
        }
        if !vm.is_symbol(key)
            && let Some(f) = own_object(vm, proto, key)
            && vm.heap.find(f, k::NAME).is_some_and(|s| matches!(&s.value, Value::Str(s) if s.is_empty()))
        {
            let name = Value::Str(vm.heap.atoms.text(key));
            vm.set_name(f, name);
        }
    }
    // A class that has got its parents later on.
    let above = vm.heap.proto(proto).and_then(|p| own_object(vm, p, k::CONSTRUCTOR));
    let is_alone = vm.heap.proto(class).is_some_and(|p| vm.heap.proto(p).is_some_and(|p| vm.heap.proto(p).is_none()));
    let is_own = own_object(vm, proto, k::CONSTRUCTOR) == Some(class);
    if let Some(above) = above.filter(|a| is_alone && is_own && *a != class)
        && vm.heap.proto(proto).is_some_and(|p| vm.heap.proto(p).is_some())
    {
        vm.heap.set_proto(class, Some(above));
    }
    let all = ARITY.get(name.as_str()).copied().unwrap_or_default();
    for w in all.split(' ').filter(|w| !w.is_empty()) {
        let (method, n) = w.split_at(w.len() - 1);
        let n = n.parse().unwrap_or(0);
        if method.is_empty() {
            vm.set_arity(class, n);
            continue;
        }
        let key = vm.heap.key(method);
        if let Some(f) = own_object(vm, proto, key) {
            vm.set_arity(f, n);
        }
    }
    true
}

fn own_object(vm: &Vm, o: Obj, key: Key) -> Option<Obj> {
    vm.heap.find(o, key)?.value.as_obj()
}

fn arity(all: &str, name: &str) -> Option<u32> {
    all.split(' ').find_map(|w| w.strip_prefix(name).filter(|n| n.len() == 1)?.parse().ok())
}

/// Whether something that has the prototypes of a node is one.
pub fn is_real(vm: &Vm, o: Obj, home: Obj) -> bool {
    let node = super::world_ref(vm).and_then(|w| w.node_proto);
    let mut above = std::iter::successors(Some(home), |o| vm.heap.proto(*o));
    // An attribute is no node here, but has something that others don't have.
    !above.any(|p| Some(p) == node)
        || matches!(vm.heap.kind(o), Kind::Host(..))
        || vm.heap.keys(o).iter().any(|(key, _)| vm.is_symbol(*key))
}

/// `finished(object, ...names)`: these were only made now, because somebody has
/// asked for one of them.
pub fn finished(vm: &mut Vm, c: Call) -> Res {
    let Some(o) = vm.arg(c, 0).as_obj() else { return Ok(Value::Undefined) };
    let mut own = HashSet::default();
    for i in 1..c.argc {
        if let Value::Str(name) = vm.arg(c, i) {
            let key = vm.heap.atoms.key(&name);
            if o != vm.global {
                belongs(vm, o, key);
                own.insert(key);
            } else if !one(vm, o, key) {
                own.insert(key);
            }
        }
    }
    vm.heap.list_members(o, |_, key| own.contains(&key));
    Ok(Value::Undefined)
}
