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
            ("getOrInsert", 2, |vm, c| get_or_insert(vm, c, false)),
            ("getOrInsertComputed", 2, |vm, c| get_or_insert(vm, c, true)),
            ("set", 2, set),
            ("has", 1, |vm, c| has(vm, c, false)),
            ("delete", 1, |vm, c| delete(vm, c, false)),
            ("clear", 0, |vm, c| clear(vm, c, false)),
            ("forEach", 1, |vm, c| for_each(vm, c, false)),
            ("keys", 0, |vm, c| iterator(vm, c, IterKind::MapKeys)),
            ("values", 0, |vm, c| iterator(vm, c, IterKind::MapValues)),
        ],
    );
    let f = vm.method(p, "entries", 0, |vm, c| iterator(vm, c, IterKind::MapEntries));
    vm.define_hidden(p, k::ITERATOR, Value::Obj(f));
    vm.getter(p, "size", |vm, c| Ok(Value::from(table(vm, c, false)?.live)));
    vm.tag(p, "Map");

    let c = vm.constructor("Set", 0, new_set, Proto::Set);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    let p = vm.proto(Proto::Set);
    vm.methods(
        p,
        &[
            ("add", 1, add),
            ("has", 1, |vm, c| has(vm, c, true)),
            ("delete", 1, |vm, c| delete(vm, c, true)),
            ("clear", 0, |vm, c| clear(vm, c, true)),
            ("forEach", 1, |vm, c| for_each(vm, c, true)),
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
    vm.getter(p, "size", |vm, c| Ok(Value::from(table(vm, c, true)?.live)));
    vm.tag(p, "Set");

    vm.constructor("WeakMap", 0, new_weak_map, Proto::WeakMap);
    let p = vm.proto(Proto::WeakMap);
    vm.methods(
        p,
        &[
            ("get", 1, weak_get),
            ("getOrInsert", 2, |vm, c| weak_get_or_insert(vm, c, false)),
            ("getOrInsertComputed", 2, |vm, c| weak_get_or_insert(vm, c, true)),
            ("set", 2, weak_set),
            ("has", 1, |vm, c| weak_has(vm, c, false)),
            ("delete", 1, |vm, c| weak_delete(vm, c, false)),
        ],
    );
    vm.tag(p, "WeakMap");
    vm.constructor("WeakSet", 0, new_weak_set, Proto::WeakSet);
    let p = vm.proto(Proto::WeakSet);
    vm.methods(
        p,
        &[
            ("add", 1, weak_add),
            ("has", 1, |vm, c| weak_has(vm, c, true)),
            ("delete", 1, |vm, c| weak_delete(vm, c, true)),
        ],
    );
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
            let f = vm.callback(c, 0)?;
            let tokens = vm.new_object(Proto::WeakMap, Kind::WeakMap(Box::default()));
            let kind = Kind::Slots(Tag::Registry, vec![f, Value::Obj(tokens)]);
            vm.new_for(c, Proto::FinalizationRegistry, kind).map(Value::Obj)
        },
        Proto::FinalizationRegistry,
    );
    let p = vm.proto(Proto::FinalizationRegistry);
    vm.methods(p, &[("register", 2, register), ("unregister", 1, unregister)]);
    vm.tag(p, "FinalizationRegistry");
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

fn table(vm: &mut Vm, c: Call, is_set: bool) -> Res<&mut Table> {
    let o = this_table(vm, c, is_set)?;
    match vm.heap.kind_mut(o) {
        Kind::Map(t) | Kind::Set(t) => Ok(t),
        _ => Err(Value::Undefined),
    }
}

fn this_table(vm: &mut Vm, c: Call, is_set: bool) -> Res<Obj> {
    if let Value::Obj(o) = vm.this(c)
        && match vm.heap.kind(o) {
            Kind::Map(_) => !is_set,
            Kind::Set(_) => is_set,
            _ => false,
        }
    {
        return Ok(o);
    }
    Err(vm.wrong_this(if is_set { "Method of Set" } else { "Method of Map" }))
}

fn get(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    Ok(table(vm, c, false)?.get(&key).cloned().unwrap_or_default())
}

fn get_or_insert(vm: &mut Vm, c: Call, computed: bool) -> Res {
    let (key, mut v) = (vm.arg(c, 0), vm.arg(c, 1));
    let t = table(vm, c, false)?;
    let known = t.get(&key).cloned();
    if computed && !vm.is_callable(&v) {
        return vm.callback(c, 1);
    }
    if let Some(v) = known {
        return Ok(v);
    }
    if computed {
        // There is no negative zero among the keys.
        let key = if let Value::Num(n) = key { Value::Num(n + 0.0) } else { key.clone() };
        v = vm.call(&v, Value::Undefined, &[key])?;
    }
    vm.heap.debt += 72;
    table(vm, c, false)?.set(key, v.clone());
    Ok(v)
}

fn set(vm: &mut Vm, c: Call) -> Res {
    let (key, v) = (vm.arg(c, 0), vm.arg(c, 1));
    vm.heap.debt += 72;
    table(vm, c, false)?.set(key, v);
    Ok(vm.this(c))
}

fn add(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    vm.heap.debt += 72;
    table(vm, c, true)?.set(v.clone(), v);
    Ok(vm.this(c))
}

fn has(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(table(vm, c, is_set)?.has(&key)))
}

fn delete(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    let key = vm.arg(c, 0);
    Ok(Value::Bool(table(vm, c, is_set)?.delete(&key)))
}

fn clear(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    table(vm, c, is_set)?.clear();
    Ok(Value::Undefined)
}

fn for_each(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    table(vm, c, is_set)?;
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    let mut i = 0;
    loop {
        let entries = &table(vm, c, is_set)?.entries;
        let Some(e) = entries.get(i) else { return Ok(Value::Undefined) };
        i += 1;
        if let Some((key, v)) = e.clone() {
            let me = vm.this(c);
            vm.call(&f, this.clone(), &[v, key, me])?;
        }
    }
}

fn iterator(vm: &mut Vm, c: Call, kind: IterKind) -> Res {
    let o = this_table(vm, c, matches!(kind, IterKind::SetValues | IterKind::SetEntries))?;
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

/// Something like a set, with what is needed of it.
struct Other {
    o: Value,
    size: f64,
    has: Value,
    keys: Value,
}

impl Other {
    fn has(&self, vm: &mut Vm, v: &Value) -> Res<bool> {
        Ok(vm.call(&self.has, self.o.clone(), std::slice::from_ref(v))?.truthy())
    }

    /// Calls `f` with all members until it returns false.
    fn each(&self, vm: &mut Vm, mut f: impl FnMut(&mut Vm, Value) -> bool) -> Res<()> {
        let i = vm.call(&self.keys, self.o.clone(), &[])?;
        if !matches!(i, Value::Obj(_)) {
            return Err(vm.type_error("keys() has not returned an iterator"));
        }
        let next = vm.get_v(&i, k::NEXT)?;
        while let Some(v) = vm.iterator_step(&i, &next)? {
            if !f(vm, v) {
                return vm.close_iterator(&i);
            }
        }
        Ok(())
    }
}

/// `this` and the argument.
fn both(vm: &mut Vm, c: Call) -> Res<(Obj, Other)> {
    let me = this_table(vm, c, true)?;
    let o = vm.arg(c, 0);
    if !matches!(o, Value::Obj(_)) {
        return Err(vm.type_error("The argument is not like a Set"));
    }
    let size = vm.get_v(&o, k::SIZE)?;
    let size = vm.to_number(&size)?;
    if size.is_nan() {
        return Err(vm.type_error("The size of the argument is not a number"));
    }
    let size = size.trunc();
    if size < 0.0 {
        return Err(vm.range_error("The size of the argument is negative"));
    }
    let has = vm.get_v(&o, k::HAS)?;
    if !vm.is_callable(&has) {
        return Err(vm.type_error("The argument has no function 'has'"));
    }
    let keys = vm.get_v(&o, k::KEYS)?;
    if !vm.is_callable(&keys) {
        return Err(vm.type_error("The argument has no function 'keys'"));
    }
    Ok((me, Other { o, size, has, keys }))
}

fn live(vm: &Vm, o: Obj) -> usize {
    if let Kind::Set(t) = vm.heap.kind(o) { t.live } else { 0 }
}

fn holds(vm: &Vm, o: Obj, v: &Value) -> bool {
    matches!(vm.heap.kind(o), Kind::Set(t) if t.has(v))
}

/// The next member from place `i` on, while the set may change.
fn next_member(vm: &Vm, o: Obj, i: &mut usize) -> Option<Value> {
    let Kind::Set(t) = vm.heap.kind(o) else { return None };
    while let Some(e) = t.entries.get(*i) {
        *i += 1;
        if let Some((v, _)) = e {
            return Some(v.clone());
        }
    }
    None
}

fn new_set_of(vm: &mut Vm, copy: Option<Obj>) -> Obj {
    let mut t = Table::default();
    if let Some(Kind::Set(from)) = copy.map(|o| vm.heap.kind(o)) {
        from.entries.iter().flatten().for_each(|(v, _)| t.set(v.clone(), v.clone()));
    }
    vm.new_object(Proto::Set, Kind::Set(Box::new(t)))
}

fn put(vm: &mut Vm, o: Obj, v: Value, there: bool) {
    if let Kind::Set(t) = vm.heap.kind_mut(o) {
        if there {
            t.set(v.clone(), v);
        } else {
            t.delete(&v);
        }
    }
}

fn union(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let out = new_set_of(vm, Some(me));
    other.each(vm, |vm, v| {
        put(vm, out, v, true);
        true
    })?;
    Ok(Value::Obj(out))
}

fn intersection(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let out = new_set_of(vm, None);
    if live(vm, me) as f64 <= other.size {
        let mut i = 0;
        while let Some(v) = next_member(vm, me, &mut i) {
            if other.has(vm, &v)? {
                put(vm, out, v, true);
            }
        }
    } else {
        other.each(vm, |vm, v| {
            if holds(vm, me, &v) {
                put(vm, out, v, true);
            }
            true
        })?;
    }
    Ok(Value::Obj(out))
}

fn difference(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let out = new_set_of(vm, Some(me));
    if live(vm, me) as f64 <= other.size {
        let mut i = 0;
        while let Some(v) = next_member(vm, me, &mut i) {
            if other.has(vm, &v)? {
                put(vm, out, v, false);
            }
        }
    } else {
        other.each(vm, |vm, v| {
            put(vm, out, v, false);
            true
        })?;
    }
    Ok(Value::Obj(out))
}

fn symmetric_difference(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let out = new_set_of(vm, Some(me));
    other.each(vm, |vm, v| {
        let mine = holds(vm, me, &v);
        put(vm, out, v, !mine);
        true
    })?;
    Ok(Value::Obj(out))
}

fn is_subset_of(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    if live(vm, me) as f64 > other.size {
        return Ok(Value::Bool(false));
    }
    let mut i = 0;
    while let Some(v) = next_member(vm, me, &mut i) {
        if !other.has(vm, &v)? {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn is_superset_of(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let mut all = live(vm, me) as f64 >= other.size;
    if all {
        other.each(vm, |vm, v| {
            all = holds(vm, me, &v);
            all
        })?;
    }
    Ok(Value::Bool(all))
}

fn is_disjoint_from(vm: &mut Vm, c: Call) -> Res {
    let (me, other) = both(vm, c)?;
    let mut apart = true;
    if live(vm, me) as f64 <= other.size {
        let mut i = 0;
        while let Some(v) = next_member(vm, me, &mut i) {
            if other.has(vm, &v)? {
                return Ok(Value::Bool(false));
            }
        }
    } else {
        other.each(vm, |vm, v| {
            apart = !holds(vm, me, &v);
            apart
        })?;
    }
    Ok(Value::Bool(apart))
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

fn weak(vm: &mut Vm, c: Call, is_set: bool) -> Res<&mut Kind> {
    let ok = match vm.this(c) {
        Value::Obj(o) => match vm.heap.kind(o) {
            Kind::WeakMap(_) => !is_set,
            Kind::WeakSet(_) => is_set,
            _ => false,
        },
        _ => false,
    };
    if !ok {
        return Err(vm.wrong_this(if is_set { "Method of WeakSet" } else { "Method of WeakMap" }));
    }
    let Value::Obj(o) = vm.this(c) else { return Err(Value::Undefined) };
    Ok(vm.heap.kind_mut(o))
}

/// The object that stands for something with an identity: itself, or one for
/// each symbol that nobody else can make.
fn identity(vm: &mut Vm, v: &Value) -> Option<Obj> {
    match v {
        Value::Obj(o) => Some(*o),
        Value::Sym(key) if !vm.symbols.values().any(|s| s == key) => Some(match vm.symbol_objects.get(key) {
            Some(o) => *o,
            None => {
                vm.heap.atoms.pin(*key);
                let o = vm.new_object(Proto::Symbol, Kind::Primitive(v.clone()));
                vm.symbol_objects.insert(*key, o);
                o
            }
        }),
        _ => None,
    }
}

fn weak_key(vm: &mut Vm, c: Call) -> Res<Obj> {
    let v = vm.arg(c, 0);
    identity(vm, &v).ok_or_else(|| {
        let what = vm.display(&v);
        vm.type_error(&format!("Invalid value used as weak key: {what}"))
    })
}

fn weak_get(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    let key = identity(vm, &key);
    Ok(match (weak(vm, c, false)?, key) {
        (Kind::WeakMap(m), Some(o)) => m.get(&o).cloned().unwrap_or_default(),
        _ => Value::Undefined,
    })
}

fn weak_set(vm: &mut Vm, c: Call) -> Res {
    weak(vm, c, false)?;
    let (key, v) = (weak_key(vm, c)?, vm.arg(c, 1));
    if let Kind::WeakMap(m) = weak(vm, c, false)? {
        m.insert(key, v);
    }
    Ok(vm.this(c))
}

fn weak_get_or_insert(vm: &mut Vm, c: Call, computed: bool) -> Res {
    weak(vm, c, false)?;
    let (key, mut v) = (weak_key(vm, c)?, vm.arg(c, 1));
    if computed {
        vm.callback(c, 1)?;
    }
    if let Kind::WeakMap(m) = weak(vm, c, false)?
        && let Some(v) = m.get(&key)
    {
        return Ok(v.clone());
    }
    if computed {
        let key = vm.arg(c, 0);
        v = vm.call(&v, Value::Undefined, &[key])?;
    }
    if let Kind::WeakMap(m) = weak(vm, c, false)? {
        m.insert(key, v.clone());
    }
    Ok(v)
}

fn weak_add(vm: &mut Vm, c: Call) -> Res {
    weak(vm, c, true)?;
    let key = weak_key(vm, c)?;
    if let Kind::WeakSet(s) = weak(vm, c, true)? {
        s.insert(key);
    }
    Ok(vm.this(c))
}

fn weak_has(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    let key = vm.arg(c, 0);
    let key = identity(vm, &key);
    Ok(Value::Bool(match (weak(vm, c, is_set)?, key) {
        (Kind::WeakMap(m), Some(o)) => m.contains_key(&o),
        (Kind::WeakSet(s), Some(o)) => s.contains(&o),
        _ => false,
    }))
}

fn weak_delete(vm: &mut Vm, c: Call, is_set: bool) -> Res {
    let key = vm.arg(c, 0);
    let key = identity(vm, &key);
    Ok(Value::Bool(match (weak(vm, c, is_set)?, key) {
        (Kind::WeakMap(m), Some(o)) => m.remove(&o).is_some(),
        (Kind::WeakSet(s), Some(o)) => s.remove(&o),
        _ => false,
    }))
}

fn new_weak_ref(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "WeakRef")?;
    let target = weak_key(vm, c)?;
    vm.new_for(c, Proto::WeakRef, Kind::WeakRef(Some(target))).map(Value::Obj)
}

fn deref(vm: &mut Vm, c: Call) -> Res {
    let target = match vm.this(c) {
        Value::Obj(o) => match vm.heap.kind(o) {
            Kind::WeakRef(r) => *r,
            _ => return Err(vm.wrong_this("WeakRef.prototype.deref")),
        },
        _ => return Err(vm.wrong_this("WeakRef.prototype.deref")),
    };
    let Some(o) = target else { return Ok(Value::Undefined) };
    if let Kind::Primitive(Value::Sym(key)) = vm.heap.kind(o)
        && vm.symbol_objects.get(key) == Some(&o)
    {
        return Ok(Value::Sym(*key));
    }
    Ok(Value::Obj(o))
}

/// The tokens with which something was registered.
fn tokens(vm: &mut Vm, c: Call) -> Res<Obj> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Slots(Tag::Registry, s) = vm.heap.kind(o)
        && let Value::Obj(t) = s[1]
    {
        return Ok(t);
    }
    Err(vm.wrong_this("Method of FinalizationRegistry"))
}

fn register(vm: &mut Vm, c: Call) -> Res {
    let all = tokens(vm, c)?;
    weak_key(vm, c)?;
    let (target, held, token) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    if target.same_value(&held) {
        return Err(vm.type_error("the value to hold must not be the target"));
    }
    let key = identity(vm, &token);
    if key.is_none() && !token.is_undefined() {
        return Err(vm.type_error("invalid token for unregistering"));
    }
    if let (Some(key), Kind::WeakMap(m)) = (key, vm.heap.kind_mut(all)) {
        m.insert(key, Value::Bool(true));
    }
    Ok(Value::Undefined)
}

fn unregister(vm: &mut Vm, c: Call) -> Res {
    let all = tokens(vm, c)?;
    let key = weak_key(vm, c)?;
    let Kind::WeakMap(m) = vm.heap.kind_mut(all) else { return Ok(Value::Undefined) };
    Ok(Value::Bool(m.remove(&key).is_some()))
}
