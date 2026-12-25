use crate::heap::Flags;
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Array", 1, construct, Proto::Array);
    vm.methods(c, &[("isArray", 1, is_array), ("of", 0, of), ("from", 1, from), ("fromAsync", 1, from_async)]);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.array_species = vm.heap.find(c, k::SPECIES).map(|s| s.value).unwrap_or_default();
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

/// The largest length of a list, and of something like a list.
const MAX_LIST: usize = u32::MAX as usize;
const MAX_LENGTH: usize = (1 << 53) - 1;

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

/// `IsArray` of the standard. Proxies that were revoked cannot tell.
pub fn is_list(vm: &mut Vm, v: &Value) -> Res<bool> {
    let mut at = v.as_obj();
    while let Some(o) = at {
        at = match vm.heap.kind(o) {
            Kind::Array(_) => return Ok(!vm.heap.get(o).disguised),
            Kind::Proxy(Some((t, _)), _) => Some(*t),
            Kind::Proxy(None, _) => return Err(vm.type_error("Cannot use a proxy that has been revoked")),
            _ => None,
        };
    }
    Ok(false)
}

fn is_array(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    is_list(vm, &v).map(Value::Bool)
}

// ---- New lists ----

/// Where the result of a method goes.
#[derive(Clone, Copy)]
struct Target {
    o: Obj,
    /// A new list of ours: nobody else knows it.
    ours: bool,
}

impl Target {
    fn list(vm: &mut Vm, n: usize) -> Res<Target> {
        if n > MAX_LIST {
            return Err(vm.range_error("Invalid array length"));
        }
        Ok(Target { o: vm.new_array(Vec::new()), ours: true })
    }

    fn made(vm: &mut Vm, f: &Value, args: &[Value]) -> Res<Target> {
        match vm.construct(f, args, None)? {
            Value::Obj(o) => Ok(Target { o, ours: false }),
            _ => Err(vm.type_error("the constructor has not made an object")),
        }
    }

    /// `ArraySpeciesCreate` of the standard.
    fn like(vm: &mut Vm, o: Obj, n: usize) -> Res<Target> {
        if !is_list(vm, &Value::Obj(o))? {
            return Target::list(vm, n);
        }
        let array = vm.proto(Proto::Array);
        let own = vm.heap.find(array, k::CONSTRUCTOR).map(|s| s.value).unwrap_or_default();
        let mut f = vm.get(o, k::CONSTRUCTOR)?;
        if f.strict_eq(&own) && vm.array_species_is_usual(&own) {
            return Target::list(vm, n);
        }
        if vm.is_constructor(&f) && vm.is_foreign(&f, Proto::Array) {
            f = Value::Undefined;
        }
        if let Value::Obj(x) = f {
            f = vm.get(x, k::SPECIES)?;
            if matches!(f, Value::Null) {
                f = Value::Undefined;
            }
        }
        if f.is_undefined() || f.strict_eq(&own) && vm.is_usual(&f, Proto::Array) {
            return Target::list(vm, n);
        }
        if !vm.is_constructor(&f) {
            return Err(vm.type_error("object.constructor[Symbol.species] is not a constructor"));
        }
        Target::made(vm, &f, &[Value::from(n)])
    }

    fn put(self, vm: &mut Vm, i: usize, v: Value) -> Res<()> {
        if self.ours
            && let Kind::Array(items) = vm.heap.kind_mut(self.o)
            && i < items.len() + (1 << 16)
        {
            items.resize(i.max(items.len()), Value::Empty);
            if i < items.len() {
                items[i] = v
            } else {
                items.push(v)
            }
            vm.heap.debt += size_of::<Value>();
            return Ok(());
        }
        let key = vm.index_key(i);
        define(vm, self.o, key, v)
    }

    /// Several at once, where nobody can notice.
    fn put_all(self, vm: &mut Vm, i: usize, new: Vec<Value>) -> Res<()> {
        vm.heap.debt += new.len() * size_of::<Value>();
        if self.ours
            && let Kind::Array(items) = vm.heap.kind_mut(self.o)
            && i == items.len()
        {
            items.extend(new);
            return Ok(());
        }
        for (n, v) in new.into_iter().enumerate() {
            if !v.is_empty() {
                self.put(vm, i + n, v)?;
            }
        }
        Ok(())
    }

    fn finish(self, vm: &mut Vm, n: usize) -> Res {
        if !self.ours || vm.length(self.o)? != n {
            vm.put(self.o, k::LENGTH, Value::from(n))?;
        }
        Ok(Value::Obj(self.o))
    }
}

fn define(vm: &mut Vm, o: Obj, key: Key, v: Value) -> Res<()> {
    if vm.define(o, key, &Descriptor::data(v, Flags::ALL))? {
        return Ok(());
    }
    Err(vm.type_error("Cannot add a property, object is not extensible"))
}

fn remove(vm: &mut Vm, o: Obj, i: usize) -> Res<()> {
    let key = vm.index_key(i);
    if vm.delete(o, key)? { Ok(()) } else { Err(vm.type_error("Cannot delete a property of this object")) }
}

fn store(vm: &mut Vm, o: Obj, i: usize, v: Value) -> Res<()> {
    let key = vm.index_key(i);
    vm.put(o, key, v)
}

/// An element, if there is one here or in the prototypes.
fn element(vm: &mut Vm, o: Obj, i: usize) -> Res<Option<Value>> {
    if let Kind::Array(items) = vm.heap.kind(o)
        && let Some(v) = items.get(i)
    {
        if !v.is_empty() {
            return Ok(Some(v.clone()));
        }
        if holes_are_empty(vm, o) {
            return Ok(None);
        }
    }
    let key = vm.index_key(i);
    if vm.has(o, key)? { vm.get(o, key).map(Some) } else { Ok(None) }
}

/// Whether a missing element is not found in a prototype either.
fn holes_are_empty(vm: &Vm, o: Obj) -> bool {
    !vm.indexed_protos
        && vm.heap.get(o).shape != crate::heap::NO_SHAPE
        && vm.heap.proto(o) == Some(vm.proto(Proto::Array))
}

/// All elements, if this is an ordinary list of `n`, where nobody notices
/// that they are read.
fn quick_items(vm: &Vm, o: Obj, n: usize) -> Option<&[Value]> {
    match vm.heap.kind(o) {
        Kind::Array(items) if items.len() == n && (holes_are_empty(vm, o) || !items.iter().any(Value::is_empty)) => {
            Some(items)
        }
        _ => None,
    }
}

/// Whether the elements can be moved around without asking anybody.
fn is_free(vm: &Vm, o: Obj) -> bool {
    let object = vm.heap.get(o);
    object.shape != crate::heap::NO_SHAPE
        && !object.sealed
        && object.extensible
        && !vm.indexed_protos
        && matches!(object.kind, Kind::Array(_))
}

fn of(vm: &mut Vm, c: Call) -> Res {
    let (this, all) = (vm.this(c), vm.args(c).to_vec());
    let n = all.len();
    let out = if vm.is_constructor(&this) && !vm.is_usual(&this, Proto::Array) {
        Target::made(vm, &this, &[Value::from(n)])?
    } else {
        Target::list(vm, n)?
    };
    out.put_all(vm, 0, all)?;
    out.finish(vm, n)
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
    let foreign = vm.is_constructor(&this) && !vm.is_usual(&this, Proto::Array);
    let map = |vm: &mut Vm, v: Value, i: usize| {
        if mapping { vm.call(&f, receiver.clone(), &[v, Value::from(i)]) } else { Ok(v) }
    };
    let iterate = vm.get_v(&source, k::ITERATOR)?;
    if iterate.is_nullish() {
        let o = vm.to_object(&source)?;
        let n = vm.length(o)?;
        let out = if foreign { Target::made(vm, &this, &[Value::from(n)])? } else { Target::list(vm, n)? };
        for i in 0..n {
            vm.breathe()?;
            let v = vm.get_index(o, i)?;
            let v = map(vm, v, i)?;
            out.put(vm, i, v)?;
        }
        return out.finish(vm, n);
    }
    let out = if foreign { Target::made(vm, &this, &[])? } else { Target::list(vm, 0)? };
    if let Value::Obj(o) = source
        && let (false, Some(items)) = (mapping, vm.plain_items(o))
    {
        let n = items.len();
        out.put_all(vm, 0, items)?;
        return out.finish(vm, n);
    }
    let i = vm.iterator_from(&source, &iterate)?;
    let next = vm.get_v(&i, k::NEXT)?;
    let mut n = 0;
    while let Some(v) = vm.iterator_step(&i, &next)? {
        if let Err(e) = map(vm, v, n).and_then(|v| out.put(vm, n, v)) {
            vm.keep(e.clone());
            let _ = vm.close_iterator(&i);
            return Err(e);
        }
        n += 1;
    }
    out.finish(vm, n)
}

/// `Array.fromAsync` is much easier to read like this. What it uses comes in
/// as arguments, so that scripts cannot replace it.
const FROM_ASYNC: &str =
    "(function (isConstructor, method, open, call, isObject, fail, define, setLength, like, async, sync) {
    return async function (C, items, f, self) {
        if (f !== undefined && typeof f !== 'function') fail('the function to map with is not a function');
        const byAsync = method(items, async);
        const bySync = byAsync === undefined ? method(items, sync) : undefined;
        let k = 0;
        if (byAsync === undefined && bySync === undefined) {
            const source = like(items), n = source.n, A = isConstructor(C) ? new C(n) : like.list(n);
            for (; k < n; k++) {
                let v = await source.o[k];
                if (f !== undefined) v = await call(f, self, v, k);
                define(A, k, v);
            }
            setLength(A, n);
            return A;
        }
        const A = isConstructor(C) ? new C() : [];
        const i = open(items, byAsync, bySync);
        for (;; k++) {
            const r = await call(i.next, i.iterator);
            if (!isObject(r)) fail('Iterator result is not an object');
            if (r.done) {
                setLength(A, k);
                return A;
            }
            let v = r.value;
            try {
                if (f !== undefined) v = await call(f, self, v, k);
                define(A, k, v);
            } catch (e) {
                try {
                    const f = method(i.iterator, 'return');
                    if (f !== undefined) await call(f, i.iterator);
                } catch {}
                throw e;
            }
        }
    };
})";

fn from_async(vm: &mut Vm, c: Call) -> Res {
    let f = match vm.from_async {
        Some(f) => f,
        None => {
            let source = crate::code::Source::new("Array.fromAsync", FROM_ASYNC);
            let code = vm.compile(&source, false)?;
            let make = vm.run_code(&code)?;
            let like = vm.native("", 0, |vm, c| {
                let v = vm.arg(c, 0);
                let (o, out) = (vm.to_object(&v)?, vm.plain_object());
                let n = vm.length(o)?;
                for (name, v) in [("o", Value::Obj(o)), ("n", Value::from(n))] {
                    let key = vm.heap.key(name);
                    vm.heap.put(out, key, v, Flags::ALL);
                }
                Ok(Value::Obj(out))
            });
            vm.method(like, "list", 0, |vm, c| {
                let n = vm.arg(c, 0);
                let n = vm.to_number(&n)? as usize;
                Target::list(vm, n).map(|t| Value::Obj(t.o))
            });
            let mut args: Vec<Value> = Vec::new();
            let natives: [Native; 8] = [
                |vm, c| Ok(Value::Bool(vm.is_constructor(&vm.arg(c, 0)))),
                |vm, c| {
                    let (v, key) = (vm.arg(c, 0), vm.arg(c, 1));
                    let key = vm.to_key(&key)?;
                    let f = vm.get_v(&v, key)?;
                    if f.is_nullish() {
                        return Ok(Value::Undefined);
                    }
                    if vm.is_callable(&f) { Ok(f) } else { Err(vm.type_error("the method is not a function")) }
                },
                |vm, c| {
                    let (v, by_async, by_sync) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
                    let is_async = !by_async.is_undefined();
                    let i = vm.iterator_from(&v, if is_async { &by_async } else { &by_sync })?;
                    let mut next = vm.get_v(&i, k::NEXT)?;
                    let mut i = i;
                    if !is_async {
                        (i, next) = vm.wait_for_values(i, next);
                    }
                    let out = vm.plain_object();
                    for (name, v) in [("iterator", i), ("next", next)] {
                        let key = vm.heap.key(name);
                        vm.heap.put(out, key, v, Flags::ALL);
                    }
                    Ok(Value::Obj(out))
                },
                |vm, c| {
                    let (f, this) = (vm.arg(c, 0), vm.arg(c, 1));
                    let args = vm.args(c).get(2..).unwrap_or_default().to_vec();
                    vm.call(&f, this, &args)
                },
                |vm, c| Ok(Value::Bool(matches!(vm.arg(c, 0), Value::Obj(_)))),
                |vm, c| {
                    let m = vm.arg(c, 0);
                    let m = vm.display(&m);
                    Err(vm.type_error(&m))
                },
                |vm, c| {
                    let (Value::Obj(o), key, v) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2)) else {
                        return Err(vm.type_error("the constructor has not made an object"));
                    };
                    let key = vm.to_key(&key)?;
                    define(vm, o, key, v).map(|()| Value::Undefined)
                },
                |vm, c| {
                    let (o, n) = (vm.arg(c, 0), vm.arg(c, 1));
                    vm.assign(&o, k::LENGTH, n, true).map(|()| Value::Undefined)
                },
            ];
            for f in natives {
                args.push(Value::Obj(vm.native("", 0, f)));
            }
            args.extend([Value::Obj(like), Value::Sym(k::ASYNC_ITERATOR), Value::Sym(k::ITERATOR)]);
            let Value::Obj(f) = vm.call(&make, Value::Undefined, &args)? else { return Ok(Value::Undefined) };
            vm.from_async = Some(f);
            f
        }
    };
    let args = [vm.this(c), vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2)];
    vm.call(&Value::Obj(f), Value::Undefined, &args)
}

// ---- Methods ----

fn at(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let (n, i) = (vm.length(o)? as f64, vm.arg(c, 0));
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { n + i } else { i };
    if i < 0.0 || i >= n { Ok(Value::Undefined) } else { vm.get_index(o, i as usize) }
}

fn concat(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let out = Target::like(vm, o, 0)?;
    let mut n = 0;
    for i in 0..=c.argc {
        let v = if i == 0 { Value::Obj(o) } else { vm.arg(c, i - 1) };
        if let Value::Obj(x) = v {
            let s = vm.get(x, k::IS_CONCAT_SPREADABLE)?;
            let spread = if s.is_undefined() { is_list(vm, &v)? } else { s.truthy() };
            if spread {
                let more = vm.length(x)?;
                if n + more > MAX_LENGTH {
                    return Err(vm.type_error("the list would be too long"));
                }
                if let Some(items) = quick_items(vm, x, more) {
                    let items = items.to_vec();
                    vm.has_room(n + more)?;
                    out.put_all(vm, n, items)?;
                } else {
                    for i in 0..more {
                        vm.breathe()?;
                        if let Some(v) = element(vm, x, i)? {
                            out.put(vm, n + i, v)?;
                        }
                    }
                }
                n += more;
                continue;
            }
        }
        if n >= MAX_LENGTH {
            return Err(vm.type_error("the list would be too long"));
        }
        out.put(vm, n, v)?;
        n += 1;
    }
    out.finish(vm, n)
}

/// Moves an element, or its absence.
fn transfer(vm: &mut Vm, o: Obj, from: usize, to: usize) -> Res<()> {
    match element(vm, o, from)? {
        Some(v) => store(vm, o, to, v),
        None => remove(vm, o, to),
    }
}

fn copy_within(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (to, from, end) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let to = vm.to_position(&to, n, 0)?;
    let from = vm.to_position(&from, n, 0)?;
    let end = vm.to_position(&end, n, n)?;
    let count = end.saturating_sub(from).min(n - to);
    let backwards = from < to && to < from + count;
    for i in 0..count {
        vm.breathe()?;
        let i = if backwards { count - 1 - i } else { i };
        transfer(vm, o, from + i, to + i)?;
    }
    Ok(Value::Obj(o))
}

/// Calls the function in the first argument for every element there is.
fn each_of(
    vm: &mut Vm,
    c: Call,
    o: Obj,
    n: usize,
    f: &Value,
    mut take: impl FnMut(&mut Vm, usize, Value, Value) -> Res<bool>,
) -> Res<()> {
    let this = vm.arg(c, 1);
    vm.many_calls(f, this, |vm, calls| {
        for i in 0..n {
            vm.breathe()?;
            let Some(v) = element(vm, o, i)? else { continue };
            let r = vm.call_next(calls, &[v.clone(), Value::from(i), Value::Obj(o)])?;
            if !take(vm, i, v, r)? {
                break;
            }
        }
        Ok(())
    })
}

fn each(vm: &mut Vm, c: Call, take: impl FnMut(&mut Vm, usize, Value, Value) -> Res<bool>) -> Res<()> {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let f = vm.callback(c, 0)?;
    each_of(vm, c, o, n, &f, take)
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

fn filter(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let f = vm.callback(c, 0)?;
    let out = Target::like(vm, o, 0)?;
    let mut count = 0;
    each_of(vm, c, o, n, &f, |vm, _, v, r| {
        if r.truthy() {
            out.put(vm, count, v)?;
            count += 1;
        }
        Ok(true)
    })?;
    Ok(Value::Obj(out.o))
}

fn map(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let f = vm.callback(c, 0)?;
    let out = Target::like(vm, o, n)?;
    each_of(vm, c, o, n, &f, |vm, i, _, r| out.put(vm, i, r).map(|()| true))?;
    if out.ours { out.finish(vm, n) } else { Ok(Value::Obj(out.o)) }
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
            let Some(v) = element(vm, o, i)? else { continue };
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
    if is_free(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
        && items.len() == n
    {
        items.iter_mut().take(b).skip(a).for_each(|x| *x = v.clone());
        return Ok(Value::Obj(o));
    }
    for i in a..b {
        vm.breathe()?;
        store(vm, o, i, v.clone())?;
    }
    Ok(Value::Obj(o))
}

/// Adds the elements of `o` to the result, and those of lists in it.
fn flatten(vm: &mut Vm, o: Obj, n: usize, depth: f64, out: Target, count: &mut usize, level: u32) -> Res<()> {
    if level > 500 {
        return Err(vm.range_error("Maximum call stack size exceeded"));
    }
    for i in 0..n {
        vm.breathe()?;
        if let Some(v) = element(vm, o, i)? {
            add_flat(vm, v, depth, out, count, level)?;
        }
    }
    Ok(())
}

fn add_flat(vm: &mut Vm, v: Value, depth: f64, out: Target, count: &mut usize, level: u32) -> Res<()> {
    if depth > 0.0
        && let Value::Obj(x) = v
        && is_list(vm, &v)?
    {
        let n = vm.length(x)?;
        return flatten(vm, x, n, depth - 1.0, out, count, level + 1);
    }
    out.put(vm, *count, v)?;
    *count += 1;
    Ok(())
}

fn flat(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let d = vm.arg(c, 0);
    let depth = if d.is_undefined() { 1.0 } else { vm.to_integer(&d)? };
    let out = Target::like(vm, o, 0)?;
    flatten(vm, o, n, depth, out, &mut 0, 0)?;
    Ok(Value::Obj(out.o))
}

fn flat_map(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let f = vm.callback(c, 0)?;
    let out = Target::like(vm, o, 0)?;
    let mut count = 0;
    each_of(vm, c, o, n, &f, |vm, _, _, r| add_flat(vm, r, 1.0, out, &mut count, 0).map(|()| true))?;
    Ok(Value::Obj(out.o))
}

fn includes(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    if n == 0 {
        return Ok(Value::Bool(false));
    }
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let from = vm.to_position(&from, n, 0)?;
    if let Some(items) = quick_items(vm, o, n) {
        let hit = |x: &Value| x.same_value_zero(&v) || x.is_empty() && v.is_undefined();
        return Ok(Value::Bool(items[from..].iter().any(hit)));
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
    if n == 0 {
        return Ok(Value::Num(-1.0));
    }
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let from = vm.to_position(&from, n, 0)?;
    if let Some(items) = quick_items(vm, o, n) {
        let found = items[from..].iter().position(|x| x.strict_eq(&v));
        return Ok(found.map_or(Value::Num(-1.0), |i| Value::from(i + from)));
    }
    for i in from..n {
        vm.breathe()?;
        if element(vm, o, i)?.is_some_and(|x| x.strict_eq(&v)) {
            return Ok(Value::from(i));
        }
    }
    Ok(Value::Num(-1.0))
}

fn last_index_of(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    if n == 0 {
        return Ok(Value::Num(-1.0));
    }
    let (v, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let end = if c.argc > 1 {
        let f = vm.to_integer(&from)?;
        if f < 0.0 { (n as f64 + f + 1.0).max(0.0) as usize } else { (f as usize).saturating_add(1).min(n) }
    } else {
        n
    };
    for i in (0..end).rev() {
        vm.breathe()?;
        if element(vm, o, i)?.is_some_and(|x| x.strict_eq(&v)) {
            return Ok(Value::from(i));
        }
    }
    Ok(Value::Num(-1.0))
}

pub fn join_items(vm: &mut Vm, o: Obj, n: usize, separator: &Str, locale: bool) -> Res {
    // A list that contains itself would never end.
    if vm.joining.contains(&o) || vm.joining.len() > 200 {
        return Ok(Value::str(""));
    }
    vm.joining.push(o);
    let r = (|| {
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
    let n = vm.length(o)?;
    let s = vm.arg(c, 0);
    let s = if s.is_undefined() { Str::new(",") } else { vm.to_str(&s)? };
    join_items(vm, o, n, &s, false)
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let f = vm.get(o, k::JOIN)?;
    if vm.is_callable(&f) { vm.call(&f, Value::Obj(o), &[]) } else { super::object::tag_of(vm, &Value::Obj(o)) }
}

fn to_locale_string(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    join_items(vm, o, n, &Str::new(","), true)
}

fn push(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let new = vm.args(c).to_vec();
    if is_free(vm, o) {
        vm.heap.debt += new.len() * size_of::<Value>();
        if let Kind::Array(items) = vm.heap.kind_mut(o) {
            items.extend(new);
            return Ok(Value::from(items.len()));
        }
    }
    let mut n = vm.length(o)?;
    if n + new.len() > MAX_LENGTH {
        return Err(vm.type_error("the list would be too long"));
    }
    for v in new {
        store(vm, o, n, v)?;
        n += 1;
    }
    vm.put(o, k::LENGTH, Value::from(n))?;
    Ok(Value::from(n))
}

fn pop(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    if is_free(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        return Ok(items.pop().unwrap_or_default().or_undefined());
    }
    let n = vm.length(o)?;
    if n == 0 {
        vm.put(o, k::LENGTH, Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let v = vm.get_index(o, n - 1)?;
    remove(vm, o, n - 1)?;
    vm.put(o, k::LENGTH, Value::from(n - 1))?;
    Ok(v)
}

/// Replaces `count` elements at `at`, once the old ones are saved.
fn replace(vm: &mut Vm, o: Obj, n: usize, at: usize, count: usize, new: Vec<Value>) -> Res<()> {
    vm.heap.debt += new.len() * size_of::<Value>();
    if is_free(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
        && items.len() == n
    {
        items.splice(at..at + count, new);
        return Ok(());
    }
    let more = new.len();
    if more < count {
        for i in at..n - count {
            vm.breathe()?;
            transfer(vm, o, i + count, i + more)?;
        }
        for i in (n - count + more..n).rev() {
            vm.breathe()?;
            remove(vm, o, i)?;
        }
    } else if more > count {
        for i in (at..n - count).rev() {
            vm.breathe()?;
            transfer(vm, o, i + count, i + more)?;
        }
    }
    for (i, v) in new.into_iter().enumerate() {
        store(vm, o, at + i, v)?;
    }
    vm.put(o, k::LENGTH, Value::from(n - count + more))
}

fn shift(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    if n == 0 {
        vm.put(o, k::LENGTH, Value::Num(0.0))?;
        return Ok(Value::Undefined);
    }
    let first = vm.get_index(o, 0)?;
    replace(vm, o, n, 0, 1, Vec::new())?;
    Ok(first)
}

fn unshift(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let new = vm.args(c).to_vec();
    let sum = n + new.len();
    if !new.is_empty() && sum > MAX_LENGTH {
        return Err(vm.type_error("the list would be too long"));
    }
    replace(vm, o, n, 0, 0, new)?;
    Ok(Value::from(sum))
}

fn splice(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let (at, count) = splice_range(vm, c, n)?;
    let new = vm.args(c).get(2..).unwrap_or_default().to_vec();
    if n - count + new.len() > MAX_LENGTH {
        return Err(vm.type_error("the list would be too long"));
    }
    let out = Target::like(vm, o, count)?;
    copy_range(vm, o, n, at, count, out)?;
    let out = out.finish(vm, count)?;
    replace(vm, o, n, at, count, new)?;
    Ok(out)
}

fn copy_range(vm: &mut Vm, o: Obj, n: usize, at: usize, count: usize, out: Target) -> Res<()> {
    if let Some(items) = quick_items(vm, o, n) {
        let items = items[at..at + count].to_vec();
        return out.put_all(vm, 0, items);
    }
    for i in 0..count {
        vm.breathe()?;
        if let Some(v) = element(vm, o, at + i)? {
            out.put(vm, i, v)?;
        }
    }
    Ok(())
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
    let n = vm.length(o)?;
    let (at, count) = splice_range(vm, c, n)?;
    let new = vm.args(c).get(2..).unwrap_or_default().to_vec();
    let sum = n - count + new.len();
    if sum > MAX_LENGTH {
        return Err(vm.type_error("the list would be too long"));
    }
    let out = Target::list(vm, sum)?;
    for i in 0..at {
        vm.breathe()?;
        let v = vm.get_index(o, i)?;
        out.put(vm, i, v)?;
    }
    let after = at + new.len();
    out.put_all(vm, at, new)?;
    for i in 0..n - at - count {
        vm.breathe()?;
        let v = vm.get_index(o, at + count + i)?;
        out.put(vm, after + i, v)?;
    }
    Ok(Value::Obj(out.o))
}

fn slice(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    // The usual way to get the arguments of a function as a list.
    if matches!(vm.heap.kind(o), Kind::Arguments(_))
        && let (Value::Num(_) | Value::Undefined, Value::Undefined) = (vm.arg(c, 0), vm.arg(c, 1))
        && let Some(items) = vm.direct_items(o).map(|i| i.to_vec())
    {
        let a = vm.arg(c, 0);
        let a = vm.to_position(&a, items.len(), 0)?;
        return Ok(Value::Obj(vm.new_array(items[a..].to_vec())));
    }
    let n = vm.length(o)?;
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, n, 0)?;
    let count = vm.to_position(&b, n, n)?.saturating_sub(a);
    let out = Target::like(vm, o, count)?;
    // The array may have become shorter while its species was asked.
    copy_range(vm, o, n, a, count, out)?;
    out.finish(vm, count)
}

fn reverse(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    if is_free(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
    {
        items.reverse();
        return Ok(Value::Obj(o));
    }
    for i in 0..n / 2 {
        vm.breathe()?;
        let j = n - 1 - i;
        let (low, high) = (element(vm, o, i)?, element(vm, o, j)?);
        match (low, high) {
            (Some(low), Some(high)) => {
                store(vm, o, i, high)?;
                store(vm, o, j, low)?;
            }
            (None, Some(high)) => {
                store(vm, o, i, high)?;
                remove(vm, o, j)?;
            }
            (Some(low), None) => {
                remove(vm, o, i)?;
                store(vm, o, j, low)?;
            }
            (None, None) => {}
        }
    }
    Ok(Value::Obj(o))
}

fn to_reversed(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let out = Target::list(vm, n)?;
    for i in 0..n {
        vm.breathe()?;
        let v = vm.get_index(o, n - 1 - i)?;
        out.put(vm, i, v)?;
    }
    Ok(Value::Obj(out.o))
}

fn with(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let at = vm.arg(c, 0);
    let at = vm.to_integer(&at)?;
    let at = if at < 0.0 { n as f64 + at } else { at };
    if at < 0.0 || at >= n as f64 {
        return Err(vm.range_error("Invalid index"));
    }
    let out = Target::list(vm, n)?;
    for i in 0..n {
        vm.breathe()?;
        let v = if i == at as usize { vm.arg(c, 1) } else { vm.get_index(o, i)? };
        out.put(vm, i, v)?;
    }
    Ok(Value::Obj(out.o))
}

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

/// Merge sort, because the comparison may fail or give nonsense.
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
    if n < 2 {
        return Ok(Value::Obj(o));
    }
    let items: Vec<Value> = match quick_items(vm, o, n) {
        Some(items) => items.iter().filter(|v| !v.is_empty()).cloned().collect(),
        None => {
            let mut all = Vec::new();
            for i in 0..n {
                vm.breathe()?;
                if let Some(v) = element(vm, o, i)? {
                    all.push(vm.keep(v));
                }
            }
            all
        }
    };
    // The script may change the array while it is being sorted.
    vm.new_array(items.clone());
    let sorted = sort_items(vm, items, &f)?;
    if is_free(vm, o)
        && let Kind::Array(items) = vm.heap.kind_mut(o)
        && items.len() == n
    {
        *items = sorted;
        items.resize(n, Value::Empty);
        return Ok(Value::Obj(o));
    }
    let count = sorted.len();
    for (i, v) in sorted.into_iter().enumerate() {
        store(vm, o, i, v)?;
    }
    for i in count..n {
        vm.breathe()?;
        remove(vm, o, i)?;
    }
    Ok(Value::Obj(o))
}

fn to_sorted(vm: &mut Vm, c: Call) -> Res {
    let f = comparison(vm, c)?;
    let o = vm.this_object(c)?;
    let n = vm.length(o)?;
    let out = Target::list(vm, n)?;
    for i in 0..n {
        vm.breathe()?;
        let v = vm.get_index(o, i)?;
        out.put(vm, i, v)?;
    }
    let items = vm.array_items(&Value::Obj(out.o));
    let sorted = sort_items(vm, items, &f)?;
    *vm.heap.kind_mut(out.o) = Kind::Array(sorted);
    Ok(Value::Obj(out.o))
}

fn iterator(vm: &mut Vm, c: Call, kind: IterKind) -> Res {
    let o = vm.this_object(c)?;
    Ok(vm.new_iterator(o, kind))
}
