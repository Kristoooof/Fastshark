//! `Map`, `Set` and the weak ones.

use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Map", 0, new_map, Proto::Map);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.method(c, "groupBy", 2, group_by);
    let p = vm.proto(Proto::Map);
    vm.methods(
        p,
        &[
            ("get", 1, get),
            ("set", 2, set),
            ("has", 1, has),
            ("delete", 1, delete),
            ("clear", 0, clear),
            ("forEach", 1, for_each),
            ("keys", 0, |vm, c| iterator(vm, c, IterKind::MapKeys)),
            ("values", 0, |vm, c| iterator(vm, c, IterKind::MapValues)),
        ],
    );
    let f = vm.method(p, "entries", 0, |vm, c| iterator(vm, c, IterKind::MapEntries));
    vm.define_hidden(p, k::ITERATOR, Value::Obj(f));
    vm.getter(p, "size", size);
    vm.tag(p, "Map");

    let c = vm.constructor("Set", 0, new_set, Proto::Set);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    let p = vm.proto(Proto::Set);
    vm.methods(
        p,
        &[
            ("add", 1, add),
            ("has", 1, has),
            ("delete", 1, delete),
            ("clear", 0, clear),
            ("forEach", 1, for_each),
            ("entries", 0, |vm, c| iterator(vm, c, IterKind::SetEntries)),
            ("union", 1, union),
            ("intersection", 1, intersection),
            ("difference", 1, difference),
            ("symmetricDifference", 1, symmetric_difference),
            ("isSubsetOf", 1, is_subset_of),
            ("isSupersetOf", 1, is_superset_of),
            ("isDisjointFrom", 1, is_disjoint_from),
        ],
    );
    let f = vm.method(p, "values", 0, |vm, c| iterator(vm, c, IterKind::SetValues));
    vm.define_hidden(p, k::KEYS, Value::Obj(f));
    vm.define_hidden(p, k::ITERATOR, Value::Obj(f));
    vm.getter(p, "size", size);
    vm.tag(p, "Set");

    vm.constructor("WeakMap", 0, new_weak_map, Proto::WeakMap);
    let p = vm.proto(Proto::WeakMap);
    vm.methods(p, &[("get", 1, weak_get), ("set", 2, weak_set), ("has", 1, weak_has), ("delete", 1, weak_delete)]);
    vm.tag(p, "WeakMap");
    vm.constructor("WeakSet", 0, new_weak_set, Proto::WeakSet);
    let p = vm.proto(Proto::WeakSet);
    vm.methods(p, &[("add", 1, weak_add), ("has", 1, weak_has), ("delete", 1, weak_delete)]);
    vm.tag(p, "WeakSet");
    vm.constructor("WeakRef", 1, new_weak_ref, Proto::WeakRef);
    let p = vm.proto(Proto::WeakRef);
    vm.method(p, "deref", 0, deref);
    vm.tag(p, "WeakRef");
    // Nobody may rely on ever being told, so nobody is.
    vm.constructor(
        "FinalizationRegistry",
        1,
        |vm, c| {
            vm.needs_new(c, "FinalizationRegistry")?;
            vm.new_for(c, Proto::FinalizationRegistry, Kind::Ordinary).map(Value::Obj)
        },
        Proto::FinalizationRegistry,
    );
    let p = vm.proto(Proto::FinalizationRegistry);
    vm.methods(p, &[("register", 2, |_, _| Ok(Value::Undefined)), ("unregister", 1, |_, _| Ok(Value::Bool(false)))]);
}

/// Fills a new collection through its own `set` or `add`, which a subclass
/// may have replaced.
fn fill(vm: &mut Vm, c: Call, o: Obj, method: crate::value::Key, pairs: bool) -> Res {
    let items = vm.arg(c, 0);
    if !items.is_nullish() {
        let f = vm.get(o, method)?;
        if !vm.is_callable(&f) {
            return Err(vm.type_error("the method for adding is not a function"));
        }
        vm.iterate(&items, |vm, v| {
            if !pairs {
                return vm.call(&f, Value::Obj(o), &[v]).map(|_| true);
            }
            let Value::Obj(e) = v else {
                let what = vm.display(&v);
                return Err(vm.type_error(&format!("Iterator value {what} is not an entry object")));
            };
            let (key, v) = (vm.get_index(e, 0)?, vm.get_index(e, 1)?);
            vm.call(&f, Value::Obj(o), &[key, v]).map(|_| true)
        })?;
    }
    Ok(Value::Obj(o))
}

fn new_map(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "Map")?;
    let o = vm.new_for(c, Proto::Map, Kind::Map(Box::default()))?;
    fill(vm, c, o, k::SET, true)
}

fn new_set(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "Set")?;
    let o = vm.new_for(c, Proto::Set, Kind::Set(Box::default()))?;
    fill(vm, c, o, k::ADD, false)
}

fn table(vm: &mut Vm, c: Call) -> Res<&mut Table> {
    let ok = matches!(vm.this(c), Value::Obj(o) if matches!(vm.heap.kind(o), Kind::Map(_) | Kind::Set(_)));
    if !ok {
        return Err(vm.wrong_this("Method of Map or Set"));
    }
    let Value::Obj(o) = vm.this(c) else { return Err(Value::Undefined) };
    match vm.heap.kind_mut(o) {
        Kind::Map(t) | Kind::Set(t) => Ok(t),
        _ => Err(Value::Undefined),
    }
}

fn get(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(table(vm, c)?.get(&key).cloned().unwrap_or_default())
}

fn set(vm: &mut Vm, c: Call) -> Res {
    let (key, v) = (vm.arg(c, 0), vm.arg(c, 1));
    vm.heap.debt += 72;
    table(vm, c)?.set(key, v);
    Ok(vm.this(c))
}

fn add(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    vm.heap.debt += 72;
    table(vm, c)?.set(v.clone(), v);
    Ok(vm.this(c))
}

fn has(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(table(vm, c)?.has(&key)))
}

fn delete(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(table(vm, c)?.delete(&key)))
}

fn clear(vm: &mut Vm, c: Call) -> Res {
    table(vm, c)?.clear();
    Ok(Value::Undefined)
}

fn size(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::from(table(vm, c)?.live))
}

fn for_each(vm: &mut Vm, c: Call) -> Res {
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    let mut i = 0;
    loop {
        let entries = &table(vm, c)?.entries;
        let Some(e) = entries.get(i) else { return Ok(Value::Undefined) };
        i += 1;
        if let Some((key, v)) = e.clone() {
            let me = vm.this(c);
            vm.call(&f, this.clone(), &[v, key, me])?;
        }
    }
}

fn iterator(vm: &mut Vm, c: Call, kind: IterKind) -> Res {
    table(vm, c)?;
    let Value::Obj(o) = vm.this(c) else { return Ok(Value::Undefined) };
    Ok(vm.new_iterator(o, kind))
}

fn group_by(vm: &mut Vm, c: Call) -> Res {
    let (items, f) = (vm.arg(c, 0), vm.callback(c, 1)?);
    let o = vm.new_object(Proto::Map, Kind::Map(Box::default()));
    let mut i = 0;
    vm.iterate(&items, |vm, v| {
        let key = vm.call(&f, Value::Undefined, &[v.clone(), Value::from(i)])?;
        i += 1;
        let known = if let Kind::Map(t) = vm.heap.kind(o) { t.get(&key).and_then(Value::as_obj) } else { None };
        let group = match known {
            Some(g) => g,
            None => {
                let g = vm.new_array(Vec::new());
                if let Kind::Map(t) = vm.heap.kind_mut(o) {
                    t.set(key, Value::Obj(g));
                }
                g
            }
        };
        if let Kind::Array(items) = vm.heap.kind_mut(group) {
            items.push(v);
        }
        Ok(true)
    })?;
    Ok(Value::Obj(o))
}

// ---- Sets as in mathematics ----

fn members(vm: &mut Vm, c: Call) -> Res<Vec<Value>> {
    Ok(table(vm, c)?.entries.iter().flatten().map(|e| e.0.clone()).collect())
}

/// The values of the argument, which only needs `keys`.
fn other(vm: &mut Vm, c: Call) -> Res<Table> {
    let v = vm.arg(c, 0);
    let mut out = Table::default();
    let keys = vm.get_v(&v, k::KEYS)?;
    if !vm.is_callable(&keys) {
        return Err(vm.type_error("The argument is not like a Set"));
    }
    let i = vm.call(&keys, v, &[])?;
    let next = vm.get_v(&i, k::NEXT)?;
    while let Some(v) = vm.iterator_step(&i, &next)? {
        out.set(v.clone(), v);
    }
    Ok(out)
}

fn set_of(vm: &mut Vm, items: impl Iterator<Item = Value>) -> Value {
    let mut t = Table::default();
    items.for_each(|v| t.set(v.clone(), v));
    Value::Obj(vm.new_object(Proto::Set, Kind::Set(Box::new(t))))
}

fn values(t: &Table) -> impl Iterator<Item = Value> + '_ {
    t.entries.iter().flatten().map(|e| e.0.clone())
}

fn union(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    Ok(set_of(vm, a.into_iter().chain(values(&b))))
}
fn intersection(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    Ok(set_of(vm, a.into_iter().filter(|v| b.has(v))))
}
fn difference(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    Ok(set_of(vm, a.into_iter().filter(|v| !b.has(v))))
}
fn symmetric_difference(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    let mut mine = Table::default();
    a.iter().for_each(|v| mine.set(v.clone(), Value::Undefined));
    let rest: Vec<Value> = values(&b).filter(|v| !mine.has(v)).collect();
    Ok(set_of(vm, a.into_iter().filter(|v| !b.has(v)).chain(rest)))
}
fn is_subset_of(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    Ok(Value::Bool(a.iter().all(|v| b.has(v))))
}
fn is_superset_of(vm: &mut Vm, c: Call) -> Res {
    let b = other(vm, c)?;
    let t = table(vm, c)?;
    Ok(Value::Bool(values(&b).all(|v| t.has(&v))))
}
fn is_disjoint_from(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (members(vm, c)?, other(vm, c)?);
    Ok(Value::Bool(!a.iter().any(|v| b.has(v))))
}

// ---- Weak ones ----

fn new_weak_map(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "WeakMap")?;
    let o = vm.new_for(c, Proto::WeakMap, Kind::WeakMap(Box::default()))?;
    fill(vm, c, o, k::SET, true)
}

fn new_weak_set(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "WeakSet")?;
    let o = vm.new_for(c, Proto::WeakSet, Kind::WeakSet(Box::default()))?;
    fill(vm, c, o, k::ADD, false)
}

fn weak(vm: &mut Vm, c: Call) -> Res<&mut Kind> {
    let ok = matches!(vm.this(c), Value::Obj(o) if matches!(vm.heap.kind(o), Kind::WeakMap(_) | Kind::WeakSet(_)));
    if !ok {
        return Err(vm.wrong_this("Method of WeakMap or WeakSet"));
    }
    let Value::Obj(o) = vm.this(c) else { return Err(Value::Undefined) };
    Ok(vm.heap.kind_mut(o))
}

fn weak_key(vm: &mut Vm, c: Call) -> Res<Obj> {
    let v = vm.arg(c, 0);
    v.as_obj().ok_or_else(|| {
        let what = vm.display(&v);
        vm.type_error(&format!("Invalid value used as weak map key: {what}"))
    })
}

fn weak_get(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(match (weak(vm, c)?, key) {
        (Kind::WeakMap(m), Value::Obj(o)) => m.get(&o).cloned().unwrap_or_default(),
        _ => Value::Undefined,
    })
}

fn weak_set(vm: &mut Vm, c: Call) -> Res {
    let (key, v) = (weak_key(vm, c)?, vm.arg(c, 1));
    if let Kind::WeakMap(m) = weak(vm, c)? {
        m.insert(key, v);
    }
    Ok(vm.this(c))
}

fn weak_add(vm: &mut Vm, c: Call) -> Res {
    let key = weak_key(vm, c)?;
    if let Kind::WeakSet(s) = weak(vm, c)? {
        s.insert(key);
    }
    Ok(vm.this(c))
}

fn weak_has(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(match (weak(vm, c)?, key) {
        (Kind::WeakMap(m), Value::Obj(o)) => m.contains_key(&o),
        (Kind::WeakSet(s), Value::Obj(o)) => s.contains(&o),
        _ => false,
    }))
}

fn weak_delete(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(match (weak(vm, c)?, key) {
        (Kind::WeakMap(m), Value::Obj(o)) => m.remove(&o).is_some(),
        (Kind::WeakSet(s), Value::Obj(o)) => s.remove(&o),
        _ => false,
    }))
}

fn new_weak_ref(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "WeakRef")?;
    let target = weak_key(vm, c)?;
    vm.new_for(c, Proto::WeakRef, Kind::WeakRef(Some(target))).map(Value::Obj)
}

fn deref(vm: &mut Vm, c: Call) -> Res {
    match vm.this(c) {
        Value::Obj(o) => match vm.heap.kind(o) {
            Kind::WeakRef(r) => Ok(r.map_or(Value::Undefined, Value::Obj)),
            _ => Err(vm.wrong_this("WeakRef.prototype.deref")),
        },
        _ => Err(vm.wrong_this("WeakRef.prototype.deref")),
    }
}
