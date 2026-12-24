use crate::heap::Flags;
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Obj, Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Array", 1, construct, Proto::Array);
    vm.methods(c, &[("isArray", 1, is_array), ("of", 0, of), ("from", 1, from)]);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    let p = vm.proto(Proto::Array);
    vm.methods(
        p,
        &[
            ("at", 1, at),
            ("concat", 1, concat),
            ("copyWithin", 2, copy_within),
            ("every", 1, every),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, |vm, c| search(vm, c, false, false)),
            ("findIndex", 1, |vm, c| search(vm, c, false, true)),
            ("findLast", 1, |vm, c| search(vm, c, true, false)),
            ("findLastIndex", 1, |vm, c| search(vm, c, true, true)),
            ("flat", 0, flat),
            ("flatMap", 1, flat_map),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("pop", 0, pop),
            ("push", 1, push),
            ("reduce", 1, |vm, c| reduce(vm, c, false)),
            ("reduceRight", 1, |vm, c| reduce(vm, c, true)),
            ("reverse", 0, reverse),
            ("shift", 0, shift),
            ("slice", 2, slice),
            ("some", 1, some),
            ("sort", 1, sort),
            ("splice", 2, splice),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("toSpliced", 2, to_spliced),
            ("toString", 0, to_string),
            ("unshift", 1, unshift),
            ("with", 2, with),
            ("keys", 0, |vm, c| iterator(vm, c, IterKind::ArrayKeys)),
            ("entries", 0, |vm, c| iterator(vm, c, IterKind::ArrayEntries)),
        ],
    );
    vm.knows(p, "push", crate::jit::Known::Push);
    let f = vm.method(p, "values", 0, |vm, c| iterator(vm, c, IterKind::ArrayValues));
    vm.define_hidden(p, k::ITERATOR, Value::Obj(f));
    vm.array_values = Some(f);
    let refuse = |vm: &mut Vm, _: Call| Err(vm.type_error("'callee' may not be accessed in strict mode functions"));
    vm.refuses = Some(vm.native("", 0, refuse));
    let hidden = vm.alloc(None, Kind::Ordinary);
    for name in [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "toReversed",
        "toSorted",
        "toSpliced",
        "values",
    ] {
        let key = vm.heap.key(name);
        vm.heap.put(hidden, key, Value::Bool(true), Flags::ALL);
    }
    vm.heap.put(p, k::UNSCOPABLES, Value::Obj(hidden), Flags::CONFIGURABLE);
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    let o = vm.new_for(c, Proto::Array, Kind::Array(Vec::new()))?;
    if let (1, Value::Num(n)) = (c.argc, vm.arg(c, 0)) {
        if !(0.0..=4294967295.0).contains(&n) || n.fract() != 0.0 {
            return Err(vm.range_error("Invalid array length"));
        }
        vm.put(o, k::LENGTH, Value::Num(n))?;
    } else {
        let items = vm.args(c).to_vec();
        *vm.heap.kind_mut(o) = Kind::Array(items);
    }
    Ok(Value::Obj(o))
}

pub fn is_array_value(vm: &Vm, v: &Value) -> bool {
    match v {
        Value::Obj(o) => match vm.heap.kind(*o) {
            Kind::Array(_) => true,
            Kind::Proxy(Some((t, _)), _) => is_array_value(vm, &Value::Obj(*t)),
            _ => false,
        },
        _ => false,
    }
}

fn is_array(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Bool(is_array_value(vm, &vm.arg(c, 0))))
}

fn of(vm: &mut Vm, c: Call) -> Res {
    let items = vm.args(c).to_vec();
    let this = vm.this(c);
    let array = vm.proto(Proto::Array);
    let own = vm.heap.find(array, k::CONSTRUCTOR).is_some_and(|s| s.value.strict_eq(&this));
    if own || !vm.is_constructor(&this) {
        return Ok(Value::Obj(vm.new_array(items)));
    }
    let o = vm.construct(&this, &[Value::from(items.len())], None)?;
    fill_other(vm, o, items)
}

/// Stores a list in an object that some constructor made.
fn fill_other(vm: &mut Vm, o: Value, items: Vec<Value>) -> Res {
    let Value::Obj(target) = o else { return Err(vm.type_error("not an object")) };
    let n = items.len();
    for (i, v) in items.into_iter().enumerate() {
        let key = vm.index_key(i);
        vm.define(target, key, &Descriptor::data(v, Flags::ALL))?;
    }
    vm.put(target, k::LENGTH, Value::from(n))?;
    Ok(o)
}

fn from(vm: &mut Vm, c: Call) -> Res {
    let (this, source, f, receiver) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let mapping = !f.is_undefined();
    if mapping && !vm.is_callable(&f) {
        return Err(vm.type_error("Array.from: when provided, the second argument must be a function"));
    }
    if source.is_nullish() {
        let what = vm.display(&source);
        return Err(vm.type_error(&format!("{what} is not iterable")));
    }
    let out = vm.new_array(Vec::new());
    let add = |vm: &mut Vm, v: Value, i: usize| -> Res<()> {
        let v = if mapping { vm.call(&f, receiver.clone(), &[v, Value::from(i)])? } else { v };
        if let Kind::Array(items) = vm.heap.kind_mut(out) {
            items.push(v);
            vm.heap.debt += size_of::<Value>();
        }
        Ok(())
    };
    if vm.get_v(&source, k::ITERATOR)?.is_nullish() {
        let o = vm.to_object(&source)?;
        let n = vm.length(o)?;
        for i in 0..n {
            vm.breathe()?;
            let v = vm.get_index(o, i)?;
            add(vm, v, i)?;
        }
    } else {
        let mut i = 0;
        vm.iterate(&source, |vm, v| {
            add(vm, v, i)?;
            i += 1;
            Ok(true)
        })?;
    }
    let array = vm.proto(Proto::Array);
    let own = vm.heap.find(array, k::CONSTRUCTOR).is_some_and(|s| s.value.strict_eq(&this));
    if own || !vm.is_constructor(&this) {
        return Ok(Value::Obj(out));
    }
    let items = vm.array_items(&Value::Obj(out));
    let o = vm.construct(&this, &[], None)?;
    fill_other(vm, o, items)
}

/// Whether an array is a plain list without holes, so that shortcuts give the
/// same result as the long way.
fn plain(vm: &Vm, o: Obj) -> bool {
    let object = vm.heap.get(o);
    object.shape != crate::heap::NO_SHAPE
        && !object.frozen
        && object.extensible
        && matches!(&object.kind, Kind::Array(items) if !items.iter().any(Value::is_empty))
}

/// A new list for the result of a method; subclasses get one of theirs.
fn species(vm: &mut Vm, o: Obj, items: Vec<Value>) -> Res {
    if !is_array_value(vm, &Value::Obj(o)) {
        return Ok(Value::Obj(vm.new_array(items)));
    }
    let array = vm.proto(Proto::Array);
    let own = vm.heap.find(array, k::CONSTRUCTOR).map(|s| s.value).unwrap_or_default();
    let mut constructor = vm.get(o, k::CONSTRUCTOR)?;
    if !constructor.strict_eq(&own)
        && let Value::Obj(x) = constructor
    {
        constructor = vm.get(x, k::SPECIES)?;
    }
    if constructor.is_nullish() || constructor.strict_eq(&own) || !vm.is_constructor(&constructor) {
        return Ok(Value::Obj(vm.new_array(items)));
    }
    let made = vm.construct(&constructor, &[Value::Num(0.0)], None)?;
    fill_other(vm, made, items)
}

fn at(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let (n, i) = (vm.length(o)? as f64, vm.arg(c, 0));
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { n + i } else { i };
    if i < 0.0 || i >= n { Ok(Value::Undefined) } else { vm.get_index(o, i as usize) }
}

fn concat(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let mut out: Vec<Value> = Vec::new();
    for i in 0..=c.argc {
        let v = if i == 0 { Value::Obj(o) } else { vm.arg(c, i - 1) };
        let mut spread = is_array_value(vm, &v);
        if let Value::Obj(x) = v {
            let s = vm.get(x, k::IS_CONCAT_SPREADABLE)?;
            if !s.is_undefined() {
                spread = s.truthy();
            }
            if spread {
                let more = if let Kind::Array(items) = vm.heap.kind(x) { items.len() } else { 0 };
                vm.has_room(out.len() + more)?;
                if let Kind::Array(items) = vm.heap.kind(x) {
                    out.extend_from_slice(items);
                    continue;
                }
                let n = vm.length(x)?;
                for i in 0..n {
                    vm.breathe()?;
                    let key = vm.index_key(i);
                    let v = if vm.has(x, key)? { vm.get(x, key)? } else { Value::Empty };
                    out.push(v);
                }
                continue;
            }
        }
        out.push(v);
    }
    vm.heap.debt += out.len() * size_of::<Value>();
    species(vm, o, out)
}

fn copy_within(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (to, from, end) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let to = vm.to_position(&to, n, 0)?;
    let from = vm.to_position(&from, n, 0)?;
    let end = vm.to_position(&end, n, n)?;
    let count = end.saturating_sub(from).min(n - to);
    let mut moved = Vec::with_capacity(count);
    for i in 0..count {
        vm.breathe()?;
        let key = vm.index_key(from + i);
        moved.push(if vm.has(o, key)? { Some(vm.get(o, key)?) } else { None });
    }
    for (i, v) in moved.into_iter().enumerate() {
        let key = vm.index_key(to + i);
        match v {
            Some(v) => vm.put(o, key, v)?,
            None => drop(vm.delete(o, key)?),
        }
    }
    Ok(Value::Obj(o))
}

/// Calls the function in the first argument for every element there is.
fn each(vm: &mut Vm, c: Call, mut f: impl FnMut(&mut Vm, usize, Value, Value) -> Res<bool>) -> Res<Obj> {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (callback, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    vm.many_calls(&callback, this, |vm, calls| {
        for i in 0..n {
            vm.breathe()?;
            let quick = match vm.heap.kind(o) {
                Kind::Array(items) => items.get(i).filter(|v| !v.is_empty()).cloned(),
                _ => None,
            };
            let v = match quick {
                Some(v) => v,
                None => {
                    let key = vm.index_key(i);
                    if !vm.has(o, key)? {
                        continue;
                    }
                    vm.get(o, key)?
                }
            };
            let r = vm.call_next(calls, &[v.clone(), Value::from(i), Value::Obj(o)])?;
            if !f(vm, i, v, r)? {
                break;
            }
        }
        Ok(o)
    })
}

fn for_each(vm: &mut Vm, c: Call) -> Res {
    each(vm, c, |_, _, _, _| Ok(true))?;
    Ok(Value::Undefined)
}

fn some(vm: &mut Vm, c: Call) -> Res {
    let mut hit = false;
    each(vm, c, |_, _, _, r| {
        hit = r.truthy();
        Ok(!hit)
    })?;
    Ok(Value::Bool(hit))
}

fn every(vm: &mut Vm, c: Call) -> Res {
    let mut all = true;
    each(vm, c, |_, _, _, r| {
        all = r.truthy();
        Ok(all)
    })?;
    Ok(Value::Bool(all))
}

/// Collects results where the garbage collector sees them.
fn gather(vm: &mut Vm, a: Obj, v: Value) {
    if let Kind::Array(items) = vm.heap.kind_mut(a) {
        items.push(v);
        vm.heap.debt += size_of::<Value>();
    }
}

fn taken(vm: &mut Vm, a: Obj) -> Vec<Value> {
    if let Kind::Array(items) = vm.heap.kind_mut(a) { std::mem::take(items) } else { Vec::new() }
}

fn filter(vm: &mut Vm, c: Call) -> Res {
    let out = vm.new_array(Vec::new());
    let o = each(vm, c, |vm, _, v, r| {
        if r.truthy() {
            gather(vm, out, v);
        }
        Ok(true)
    })?;
    let items = taken(vm, out);
    species(vm, o, items)
}

fn map(vm: &mut Vm, c: Call) -> Res {
    let out = vm.new_array(Vec::new());
    let mut last = 0;
    let o = each(vm, c, |vm, i, _, r| {
        (last..i).for_each(|_| gather(vm, out, Value::Empty));
        last = i + 1;
        gather(vm, out, r);
        Ok(true)
    })?;
    let mut items = taken(vm, out);
    let n = vm.length(o)?;
    if n > items.len() && n < items.len() + (1 << 20) {
        items.resize(n, Value::Empty);
    }
    species(vm, o, items)
}

fn search(vm: &mut Vm, c: Call, backwards: bool, index: bool) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    vm.many_calls(&f, this, |vm, calls| {
        for i in 0..n {
            vm.breathe()?;
            let i = if backwards { n - 1 - i } else { i };
            let v = vm.get_index(o, i)?;
            if vm.call_next(calls, &[v.clone(), Value::from(i), Value::Obj(o)])?.truthy() {
                return Ok(if index { Value::from(i) } else { v });
            }
        }
        Ok(if index { Value::Num(-1.0) } else { Value::Undefined })
    })
}

fn reduce(vm: &mut Vm, c: Call, backwards: bool) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let f = vm.callback(c, 0)?;
    let mut total = (c.argc > 1).then(|| vm.arg(c, 1));
    let total = vm.many_calls(&f, Value::Undefined, |vm, calls| {
        for i in 0..n {
            vm.breathe()?;
            let i = if backwards { n - 1 - i } else { i };
            let quick = match vm.heap.kind(o) {
                Kind::Array(items) => items.get(i).filter(|v| !v.is_empty()).cloned(),
                _ => None,
            };
            let v = match quick {
                Some(v) => v,
                None => {
                    let key = vm.index_key(i);
                    if !vm.has(o, key)? {
                        continue;
                    }
                    vm.get_index(o, i)?
                }
            };
            total = Some(match total {
                Some(t) => vm.call_next(calls, &[t, v, Value::from(i), Value::Obj(o)])?,
                None => v,
            });
        }
        Ok(total)
    })?;
    total.ok_or_else(|| vm.type_error("Reduce of empty array with no initial value"))
}

fn fill(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (v, a, b) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let a = vm.to_position(&a, n, 0)?;
    let b = vm.to_position(&b, n, n)?;
    if !vm.heap.get(o).frozen
        && let Kind::Array(items) = vm.heap.kind_mut(o)
        && items.len() == n
    {
        items.iter_mut().take(b).skip(a).for_each(|x| *x = v.clone());
        return Ok(Value::Obj(o));
    }
    for i in a..b {
        vm.breathe()?;
        let key = vm.index_key(i);
        vm.put(o, key, v.clone())?;
    }
    Ok(Value::Obj(o))
}

fn flatten(vm: &mut Vm, items: Vec<Value>, depth: f64, out: Obj, level: u32) -> Res<()> {
    if level > 500 {
        return Err(vm.range_error("Maximum call stack size exceeded"));
    }
    for v in items {
        if depth >= 1.0 && is_array_value(vm, &v) {
            let inner = vm.list(&v)?;
            flatten(vm, inner, depth - 1.0, out, level + 1)?;
        } else {
            gather(vm, out, v);
        }
    }
    Ok(())
}

fn present(vm: &mut Vm, o: Obj) -> Res<Vec<Value>> {
    if let Kind::Array(items) = vm.heap.kind(o) {
        return Ok(items.iter().filter(|v| !v.is_empty()).cloned().collect());
    }
    vm.list(&Value::Obj(o))
}

fn flat(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let d = vm.arg(c, 0);
    let depth = if d.is_undefined() { 1.0 } else { vm.to_integer(&d)? };
    let items = present(vm, o)?;
    let out = vm.new_array(Vec::new());
    flatten(vm, items, depth, out, 0)?;
    let items = taken(vm, out);
    species(vm, o, items)
}

fn flat_map(vm: &mut Vm, c: Call) -> Res {
    let out = vm.new_array(Vec::new());
    let o = each(vm, c, |vm, _, _, r| flatten(vm, vec![r], 1.0, out, 0).map(|()| true))?;
    let items = taken(vm, out);
    species(vm, o, items)
}

fn includes(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let from = vm.to_position(&from, n, 0)?;
    if let Kind::Array(items) = vm.heap.kind(o) {
        let hit = |x: &Value| x.same_value_zero(&v) || x.is_empty() && v.is_undefined();
        return Ok(Value::Bool(items.iter().skip(from).any(hit)));
    }
    for i in from..n {
        vm.breathe()?;
        if vm.get_index(o, i)?.same_value_zero(&v) {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

fn index_of(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let from = vm.to_position(&from, n, 0)?;
    if let Kind::Array(items) = vm.heap.kind(o) {
        let found = items.iter().skip(from).position(|x| x.strict_eq(&v));
        return Ok(found.map_or(Value::Num(-1.0), |i| Value::from(i + from)));
    }
    for i in from..n {
        vm.breathe()?;
        let key = vm.index_key(i);
        if vm.has(o, key)? && vm.get(o, key)?.strict_eq(&v) {
            return Ok(Value::from(i));
        }
    }
    Ok(Value::Num(-1.0))
}

fn last_index_of(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let end = if c.argc > 1 {
        let f = vm.to_integer(&from)?;
        if f < 0.0 { (n as f64 + f + 1.0).max(0.0) as usize } else { (f as usize).saturating_add(1).min(n) }
    } else {
        n
    };
    for i in (0..end).rev() {
        vm.breathe()?;
        let key = vm.index_key(i);
        if vm.has(o, key)? && vm.get(o, key)?.strict_eq(&v) {
            return Ok(Value::from(i));
        }
    }
    Ok(Value::Num(-1.0))
}

pub fn join_items(vm: &mut Vm, o: Obj, separator: &Str, locale: bool) -> Res {
    // A list that contains itself would never end.
    if vm.joining.contains(&o) || vm.joining.len() > 200 {
        return Ok(Value::str(""));
    }
    vm.joining.push(o);
    let r = (|| {
        let n = vm.length(o)?;
        let mut out = Str::default();
        for i in 0..n {
            vm.breathe()?;
            if i > 0 {
                out = vm.concat(&out, separator)?;
            }
            let v = vm.get_index(o, i)?;
            if !v.is_nullish() {
                let v = if locale {
                    let key = vm.heap.key("toLocaleString");
                    vm.call_method(&v, key, &[])?
                } else {
                    v
                };
                let s = vm.to_str(&v)?;
                out = vm.concat(&out, &s)?;
            }
        }
        Ok(Value::Str(out))
    })();
    vm.joining.pop();
    r
}

fn join(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let s = vm.arg(c, 0);
    let s = if s.is_undefined() { Str::new(",") } else { vm.to_str(&s)? };
    join_items(vm, o, &s, false)
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let f = vm.get(o, k::JOIN)?;
    if vm.is_callable(&f) { vm.call(&f, Value::Obj(o), &[]) } else { Ok(Value::str("[object Object]")) }
}

fn to_locale_string(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    join_items(vm, o, &Str::new(","), true)
}

fn push(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let new = vm.args(c).to_vec();
    if vm.heap.get(o).shape != crate::heap::NO_SHAPE && vm.heap.get(o).extensible {
        vm.heap.debt += new.len() * size_of::<Value>();
        if let Kind::Array(items) = vm.heap.kind_mut(o) {
            items.extend(new);
            return Ok(Value::from(items.len()));
        }
    }
    let mut n = vm.length(o)?;
    for v in new {
        let key = vm.index_key(n);
        vm.put(o, key, v)?;
        n += 1;
    }
    vm.put(o, k::LENGTH, Value::from(n))?;
    Ok(Value::from(n))
}

fn pop(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    if plain_enough(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        return Ok(items.pop().unwrap_or_default().or_undefined());
    }
    let n = vm.length(o)?;
    if n == 0 {
        vm.put(o, k::LENGTH, Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let key = vm.index_key(n - 1);
    let v = vm.get(o, key)?;
    if !vm.delete(o, key)? {
        return Err(vm.type_error("Cannot delete property of a sealed array"));
    }
    vm.put(o, k::LENGTH, Value::from(n - 1))?;
    Ok(v)
}

/// Like `plain`, without looking at every element.
fn plain_enough(vm: &Vm, o: Obj) -> bool {
    let object = vm.heap.get(o);
    object.shape != crate::heap::NO_SHAPE
        && !object.sealed
        && object.extensible
        && matches!(object.kind, Kind::Array(_))
}

/// Replaces `count` elements at `at`; gives those removed.
fn replace(vm: &mut Vm, o: Obj, at: usize, count: usize, new: Vec<Value>) -> Res<Vec<Value>> {
    vm.heap.debt += new.len() * size_of::<Value>();
    if plain_enough(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        let at = at.min(items.len());
        let end = (at + count).min(items.len());
        return Ok(items.splice(at..end, new).collect());
    }
    let n = vm.length(o)?;
    if n > 1 << 24 {
        return Err(vm.range_error("Invalid array length"));
    }
    let mut all = Vec::with_capacity(n);
    for i in 0..n {
        vm.breathe()?;
        let key = vm.index_key(i);
        all.push(if vm.has(o, key)? { vm.get(o, key)? } else { Value::Empty });
    }
    let at = at.min(n);
    let removed: Vec<Value> = all.splice(at..(at + count).min(n), new).collect();
    for (i, v) in all.iter().enumerate() {
        let key = vm.index_key(i);
        if v.is_empty() {
            vm.delete(o, key)?;
        } else {
            vm.put(o, key, v.clone())?;
        }
    }
    for i in (all.len()..n).rev() {
        vm.breathe()?;
        let key = vm.index_key(i);
        if !vm.delete(o, key)? {
            return Err(vm.type_error("Cannot delete property of a sealed array"));
        }
    }
    vm.put(o, k::LENGTH, Value::from(all.len()))?;
    Ok(removed)
}

fn shift(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let first = replace(vm, o, 0, 1, Vec::new())?;
    Ok(first.into_iter().next().unwrap_or_default().or_undefined())
}

fn unshift(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let new = vm.args(c).to_vec();
    replace(vm, o, 0, 0, new)?;
    vm.length(o).map(Value::from)
}

fn splice(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (at, count) = splice_range(vm, c, n)?;
    let new = vm.args(c).get(2..).unwrap_or_default().to_vec();
    let removed = replace(vm, o, at, count, new)?;
    species(vm, o, removed)
}

fn splice_range(vm: &mut Vm, c: Call, n: usize) -> Res<(usize, usize)> {
    let (at, count) = (vm.arg(c, 0), vm.arg(c, 1));
    let at = vm.to_position(&at, n, 0)?;
    let count = match c.argc {
        0 => 0,
        1 => n - at,
        _ => vm.to_integer(&count)?.clamp(0.0, (n - at) as f64) as usize,
    };
    Ok((at, count))
}

fn to_spliced(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let mut items = vm.list(&Value::Obj(o))?;
    let (at, count) = splice_range(vm, c, items.len())?;
    let new = vm.args(c).get(2..).unwrap_or_default().to_vec();
    items.splice(at..at + count, new);
    Ok(Value::Obj(vm.new_array(items)))
}

fn slice(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, n, 0)?;
    let b = vm.to_position(&b, n, n)?;
    let items = match vm.heap.kind(o) {
        Kind::Array(items) if items.len() == n => items[a..b.max(a)].to_vec(),
        _ => {
            let mut out = Vec::new();
            for i in a..b {
                vm.breathe()?;
                let key = vm.index_key(i);
                out.push(if vm.has(o, key)? { vm.get(o, key)? } else { Value::Empty });
            }
            out
        }
    };
    vm.heap.debt += items.len() * size_of::<Value>();
    species(vm, o, items)
}

fn reverse(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    if plain(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        items.reverse();
        return Ok(Value::Obj(o));
    }
    let n = vm.length(o)?;
    for i in 0..n / 2 {
        vm.breathe()?;
        let (a, b) = (vm.index_key(i), vm.index_key(n - 1 - i));
        let x = if vm.has(o, a)? { Some(vm.get(o, a)?) } else { None };
        let y = if vm.has(o, b)? { Some(vm.get(o, b)?) } else { None };
        for (key, v) in [(a, y), (b, x)] {
            match v {
                Some(v) => vm.put(o, key, v)?,
                None => drop(vm.delete(o, key)?),
            }
        }
    }
    Ok(Value::Obj(o))
}

fn to_reversed(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let mut items = vm.list(&Value::Obj(o))?;
    items.reverse();
    Ok(Value::Obj(vm.new_array(items)))
}

fn with(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let mut items = vm.list(&Value::Obj(o))?;
    let i = vm.arg(c, 0);
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { items.len() as f64 + i } else { i };
    if i < 0.0 || i >= items.len() as f64 {
        return Err(vm.range_error("Invalid index"));
    }
    items[i as usize] = vm.arg(c, 1);
    Ok(Value::Obj(vm.new_array(items)))
}

/// Merge sort, because the comparison may fail or give nonsense.
/// Whether `f` is `(a, b) => a - b`, or the other way round, and there are
/// only numbers: then nobody notices if it is not called.
fn numbers_in_order(vm: &Vm, items: &[Value], f: &Value) -> Option<bool> {
    use crate::code::Op;
    let Kind::Function(c) = vm.heap.kind(f.as_obj()?) else { return None };
    let code = &c.code.linked.get()?.code;
    let plain = code.params == 2 && code.locals == 2 && code.rest.is_none() && !code.is_async && !code.is_generator;
    let ops: Vec<Op> = code.ops.iter().copied().filter(|o| !matches!(o, Op::Prologue | Op::Nop)).collect();
    let down = match ops[..] {
        [Op::GetLocals(0, 1), Op::Sub, Op::Return, ..] => false,
        [Op::GetLocals(1, 0), Op::Sub, Op::Return, ..] => true,
        _ => return None,
    };
    let numbers = items.iter().all(|v| matches!(v, Value::Num(n) if n.is_finite()));
    (plain && numbers).then_some(down)
}

pub fn sort_items(vm: &mut Vm, items: Vec<Value>, f: &Value) -> Res<Vec<Value>> {
    let undefined = items.iter().filter(|v| v.is_undefined()).count();
    let mut items: Vec<Value> = items.into_iter().filter(|v| !v.is_undefined()).collect();
    if f.is_undefined() {
        if items.iter().all(|v| matches!(v, Value::Str(_))) {
            items.sort_by(|a, b| match (a, b) {
                (Value::Str(a), Value::Str(b)) => a.cmp(b),
                _ => std::cmp::Ordering::Equal,
            });
        } else {
            let mut keyed = Vec::with_capacity(items.len());
            for v in items {
                keyed.push((vm.to_str(&v)?, v));
            }
            keyed.sort_by(|a, b| a.0.cmp(&b.0));
            items = keyed.into_iter().map(|e| e.1).collect();
        }
    } else {
        if let Some(down) = numbers_in_order(vm, &items, f) {
            let number = |v: &Value| if let Value::Num(n) = v { *n } else { 0.0 };
            let order = |a: &Value, b: &Value| number(a).partial_cmp(&number(b)).unwrap_or(std::cmp::Ordering::Equal);
            if down {
                items.sort_by(|a, b| order(b, a))
            } else {
                items.sort_by(order)
            }
            items.resize(items.len() + undefined, Value::Undefined);
            return Ok(items);
        }
        items = vm.many_calls(f, Value::Undefined, |vm, calls| {
            let mut width = 1;
            let mut other = Vec::with_capacity(items.len());
            while width < items.len() {
                other.clear();
                for chunk in items.chunks(width * 2) {
                    let (a, b) = chunk.split_at(width.min(chunk.len()));
                    let (mut i, mut j) = (0, 0);
                    while i < a.len() && j < b.len() {
                        let r = vm.call_next(calls, &[a[i].clone(), b[j].clone()])?;
                        let r = if let Value::Num(n) = r { n } else { vm.to_number(&r)? };
                        if r > 0.0 {
                            other.push(b[j].clone());
                            j += 1;
                        } else {
                            other.push(a[i].clone());
                            i += 1;
                        }
                    }
                    other.extend_from_slice(&a[i..]);
                    other.extend_from_slice(&b[j..]);
                }
                std::mem::swap(&mut items, &mut other);
                width *= 2;
            }
            Ok(items)
        })?;
    }
    items.resize(items.len() + undefined, Value::Undefined);
    Ok(items)
}

fn comparison(vm: &mut Vm, c: Call) -> Res {
    let f = vm.arg(c, 0);
    if f.is_undefined() || vm.is_callable(&f) {
        return Ok(f);
    }
    Err(vm.type_error("The comparison function must be either a function or undefined"))
}

fn sort(vm: &mut Vm, c: Call) -> Res {
    let f = comparison(vm, c)?;
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let items = present(vm, o)?;
    // The script may change the array while it is being sorted.
    vm.new_array(items.clone());
    let sorted = sort_items(vm, items, &f)?;
    if plain_enough(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        *items = sorted;
        items.resize(n, Value::Empty);
        return Ok(Value::Obj(o));
    }
    let count = sorted.len();
    for (i, v) in sorted.into_iter().enumerate() {
        let key = vm.index_key(i);
        vm.put(o, key, v)?;
    }
    for i in count..n {
        vm.breathe()?;
        let key = vm.index_key(i);
        vm.delete(o, key)?;
    }
    Ok(Value::Obj(o))
}

fn to_sorted(vm: &mut Vm, c: Call) -> Res {
    let f = comparison(vm, c)?;
    let o = vm.this_object(c)?;
    let items = vm.list(&Value::Obj(o))?;
    let copy = vm.new_array(items.clone());
    let sorted = sort_items(vm, items, &f)?;
    *vm.heap.kind_mut(copy) = Kind::Array(sorted);
    Ok(Value::Obj(copy))
}

fn iterator(vm: &mut Vm, c: Call, kind: IterKind) -> Res {
    let o = vm.this_object(c)?;
    Ok(vm.new_iterator(o, kind))
}
