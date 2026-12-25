//! Typed arrays.

use super::buffer::{allocate, index};
use crate::object::*;
use crate::realm::{Proto, k};
use crate::typed::View;
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{Call, Vm};
use std::cmp::Ordering;

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::TypedArray);
    let base = vm.constructor_for(
        "TypedArray",
        0,
        |vm, _| Err(vm.type_error("Abstract class TypedArray not directly constructable")),
        p,
    );
    vm.accessor(base, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.methods(base, &[("from", 1, from), ("of", 0, of)]);
    vm.getter(p, "length", |vm, c| getter(vm, c, |v| v.len));
    let key = vm.heap.key("length");
    if let Some(s) = vm.heap.find(p, key)
        && let Value::Accessor(Some(f), _) = s.value
    {
        vm.known.insert(f.obj(), crate::jit::Known::TypedLen);
    }
    vm.getter(p, "byteLength", |vm, c| getter(vm, c, |v| v.len * v.e.size()));
    vm.getter(p, "byteOffset", |vm, c| getter(vm, c, |v| v.offset));
    vm.getter(p, "buffer", |vm, c| {
        let o = this_typed(vm, c)?;
        Ok(vm.typed(o).map_or(Value::Undefined, |t| Value::Obj(t.0)))
    });
    vm.accessor(
        p,
        k::TO_STRING_TAG,
        "[Symbol.toStringTag]",
        |vm, c| {
            let e = vm.this(c).as_obj().and_then(|o| vm.typed(o)).map(|t| t.1);
            Ok(e.map_or(Value::Undefined, |e| Value::str(name(e))))
        },
        None,
    );
    vm.methods(
        p,
        &[
            ("at", 1, at),
            ("copyWithin", 2, copy_within),
            ("entries", 0, |vm, c| iterator(vm, c, IterKind::ArrayEntries)),
            ("every", 1, |vm, c| {
                let mut all = true;
                each(vm, c, false, |_, r, _, _| {
                    all = r;
                    r
                })?;
                Ok(Value::Bool(all))
            }),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, |vm, c| find(vm, c, false, false)),
            ("findIndex", 1, |vm, c| find(vm, c, false, true)),
            ("findLast", 1, |vm, c| find(vm, c, true, false)),
            ("findLastIndex", 1, |vm, c| find(vm, c, true, true)),
            ("forEach", 1, |vm, c| each(vm, c, false, |_, _, _, _| true).map(|()| Value::Undefined)),
            ("includes", 1, |vm, c| search(vm, c, Search::Includes)),
            ("indexOf", 1, |vm, c| search(vm, c, Search::First)),
            ("join", 1, join),
            ("keys", 0, |vm, c| iterator(vm, c, IterKind::ArrayKeys)),
            ("lastIndexOf", 1, |vm, c| search(vm, c, Search::Last)),
            ("map", 1, map),
            ("reduce", 1, |vm, c| reduce(vm, c, false)),
            ("reduceRight", 1, |vm, c| reduce(vm, c, true)),
            ("reverse", 0, reverse),
            ("set", 1, set),
            ("slice", 2, slice),
            ("some", 1, |vm, c| {
                let mut any = false;
                each(vm, c, false, |_, r, _, _| {
                    any = r;
                    !r
                })?;
                Ok(Value::Bool(any))
            }),
            ("sort", 1, sort),
            ("subarray", 2, subarray),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("with", 2, with),
        ],
    );
    let f = vm.method(p, "values", 0, |vm, c| iterator(vm, c, IterKind::ArrayValues));
    vm.define_hidden(p, k::ITERATOR, Value::Obj(f));
    // This one is the function of ordinary lists.
    let array = vm.proto(Proto::Array);
    if let Some(s) = vm.heap.find(array, k::TO_STRING) {
        vm.define_hidden(p, k::TO_STRING, s.value);
    }
    macro_rules! all {
        ($($e:ident),+) => {[$((Element::$e, (|vm, c| construct(vm, c, Element::$e)) as Native)),+]};
    }
    for (e, f) in all!(I8, U8, U8Clamped, I16, U16, I32, U32, F16, F32, F64, I64, U64) {
        let proto = proto_of(e);
        let c = vm.constructor(name(e), 3, f, proto);
        vm.heap.set_proto(c, Some(base));
        let p = vm.proto(proto);
        for o in [c, p] {
            vm.constant(o, "BYTES_PER_ELEMENT", Value::from(e.size()));
        }
        if e == Element::U8 {
            vm.methods(c, &[("fromBase64", 1, from_base64), ("fromHex", 1, from_hex)]);
            vm.methods(
                p,
                &[
                    ("setFromBase64", 1, set_from_base64),
                    ("setFromHex", 1, set_from_hex),
                    ("toBase64", 0, to_base64),
                    ("toHex", 0, to_hex),
                ],
            );
        }
    }
}

pub fn proto_of(e: Element) -> Proto {
    match e {
        Element::I8 => Proto::I8,
        Element::U8 => Proto::U8,
        Element::U8Clamped => Proto::U8Clamped,
        Element::I16 => Proto::I16,
        Element::U16 => Proto::U16,
        Element::I32 => Proto::I32,
        Element::U32 => Proto::U32,
        Element::F16 => Proto::F16,
        Element::F32 => Proto::F32,
        Element::F64 => Proto::F64,
        Element::I64 => Proto::I64,
        Element::U64 => Proto::U64,
    }
}

pub fn name(e: Element) -> &'static str {
    match e {
        Element::I8 => "Int8Array",
        Element::U8 => "Uint8Array",
        Element::U8Clamped => "Uint8ClampedArray",
        Element::I16 => "Int16Array",
        Element::U16 => "Uint16Array",
        Element::I32 => "Int32Array",
        Element::U32 => "Uint32Array",
        Element::F16 => "Float16Array",
        Element::F32 => "Float32Array",
        Element::F64 => "Float64Array",
        Element::I64 => "BigInt64Array",
        Element::U64 => "BigUint64Array",
    }
}

fn this_typed(vm: &mut Vm, c: Call) -> Res<Obj> {
    match vm.this(c) {
        Value::Obj(o) if matches!(vm.heap.kind(o), Kind::Typed(_)) => Ok(o),
        _ => Err(vm.wrong_this("Method of typed array")),
    }
}

fn getter(vm: &mut Vm, c: Call, f: fn(View) -> usize) -> Res {
    let o = this_typed(vm, c)?;
    Ok(Value::from(vm.view(o).map_or(0, f)))
}

fn lost(vm: &mut Vm) -> Value {
    vm.type_error("the buffer of the typed array is detached or too short")
}

/// The view behind `this`, which has to be usable.
fn this_view(vm: &mut Vm, c: Call) -> Res<View> {
    let o = this_typed(vm, c)?;
    vm.view(o).ok_or_else(|| lost(vm))
}

/// The length that is left of an array after foreign code has run.
fn length_now(vm: &Vm, o: Obj) -> usize {
    vm.view(o).map_or(0, |v| v.len)
}

fn at_or_undefined(vm: &Vm, o: Obj, i: usize) -> Value {
    vm.typed_get(o, i).unwrap_or_default()
}

fn items(vm: &Vm, o: Obj, n: usize) -> Vec<Value> {
    (0..n).map(|i| at_or_undefined(vm, o, i)).collect()
}

fn make(vm: &mut Vm, e: Element, n: usize) -> Res<Obj> {
    let b = allocate(vm, n.saturating_mul(e.size()))?;
    let t = vm.new_view(b, e, 0, Some(n));
    Ok(vm.new_object(proto_of(e), Kind::Typed(t)))
}

// ---- Making them ----

fn construct(vm: &mut Vm, c: Call, e: Element) -> Res {
    if c.new_target.is_none() {
        return Err(vm.type_error("Constructor of a typed array requires 'new'"));
    }
    let size = e.size();
    let first = vm.arg(c, 0);
    let Value::Obj(source) = first else {
        let n = index(vm, &first)?;
        let o = vm.new_for(c, proto_of(e), Kind::Ordinary)?;
        return finish(vm, o, e, n).map(Value::Obj);
    };
    let o = vm.new_for(c, proto_of(e), Kind::Ordinary)?;
    match vm.heap.kind(source) {
        Kind::Buffer(_) | Kind::Shared(_) => {
            let (offset, length) = (vm.arg(c, 1), vm.arg(c, 2));
            let offset = index(vm, &offset)?;
            if !offset.is_multiple_of(size) {
                return Err(vm.range_error(&format!("start offset should be a multiple of {size}")));
            }
            let n = if length.is_undefined() { None } else { Some(index(vm, &length)?) };
            let Some(total) = vm.buffer_len(source) else { return Err(lost(vm)) };
            let declared = match n {
                None if vm.buffer_max(source).is_some() => {
                    if offset > total {
                        return Err(vm.range_error("Start offset is outside the bounds of the buffer"));
                    }
                    None
                }
                None => {
                    if !total.is_multiple_of(size) {
                        return Err(vm.range_error(&format!("byte length should be a multiple of {size}")));
                    }
                    match total.checked_sub(offset) {
                        Some(rest) => Some(rest / size),
                        None => return Err(vm.range_error("Start offset is outside the bounds of the buffer")),
                    }
                }
                Some(n) => {
                    if n.checked_mul(size).and_then(|b| b.checked_add(offset)).is_none_or(|end| end > total) {
                        return Err(vm.range_error("Invalid typed array length"));
                    }
                    Some(n)
                }
            };
            let t = vm.new_view(source, e, offset, declared);
            *vm.heap.kind_mut(o) = Kind::Typed(t);
        }
        Kind::Typed(t) => {
            let other = t.element;
            let Some(v) = vm.view(source) else { return Err(lost(vm)) };
            finish(vm, o, e, v.len)?;
            if other.is_big() != e.is_big() {
                return Err(vm.type_error("Cannot mix BigInt and other types, use explicit conversions"));
            }
            copy(vm, v, o, 0);
        }
        _ => {
            let f = vm.get(source, k::ITERATOR)?;
            if f.is_nullish() {
                let n = vm.length(source)?;
                finish(vm, o, e, n)?;
                for i in 0..n {
                    let v = vm.get_index(source, i)?;
                    vm.typed_set(o, i, &v)?;
                }
            } else {
                let all = collect(vm, &first, f)?;
                finish(vm, o, e, all.len())?;
                for (i, v) in all.iter().enumerate() {
                    vm.typed_set(o, i, v)?;
                }
            }
        }
    }
    Ok(Value::Obj(o))
}

/// Turns a new object into an array with `n` zeros.
fn finish(vm: &mut Vm, o: Obj, e: Element, n: usize) -> Res<Obj> {
    let b = allocate(vm, n.saturating_mul(e.size()))?;
    let t = vm.new_view(b, e, 0, Some(n));
    *vm.heap.kind_mut(o) = Kind::Typed(t);
    Ok(o)
}

/// Everything a loop over `v` gives; `f` is its `Symbol.iterator`.
fn collect(vm: &mut Vm, v: &Value, f: Value) -> Res<Vec<Value>> {
    if let Value::Obj(o) = v
        && let Some(all) = vm.plain_items(*o)
    {
        return Ok(all);
    }
    if !vm.is_callable(&f) {
        return Err(vm.type_error("Symbol.iterator is not a function"));
    }
    let i = vm.call(&f, v.clone(), &[])?;
    if !matches!(i, Value::Obj(_)) {
        return Err(vm.type_error("Result of the Symbol.iterator method is not an object"));
    }
    let next = vm.get_v(&i, k::NEXT)?;
    let mut out = Vec::new();
    while let Some(v) = vm.iterator_step(&i, &next)? {
        out.push(vm.keep(v));
    }
    Ok(out)
}

/// Copies all of a view into an array, from `at` on.
fn copy(vm: &mut Vm, v: View, to: Obj, at: usize) {
    let Some(w) = vm.view(to) else { return };
    let n = v.len.min(w.len.saturating_sub(at));
    let same = v.e == w.e || v.e.size() == 1 && w.e.size() == 1 && w.e != Element::U8Clamped;
    if same {
        let bytes = vm.copy_out(v.buffer, v.offset, v.offset + n * v.e.size());
        return vm.copy_in(w.buffer, w.offset + at * w.e.size(), &bytes);
    }
    let all = items(vm, v.o, n);
    for (i, x) in all.iter().enumerate() {
        vm.typed_store(to, at + i, x);
    }
}

/// Calls a constructor, which has to give an array of at least `n`.
fn create(vm: &mut Vm, f: &Value, args: &[Value], n: Option<usize>) -> Res<View> {
    let new = vm.construct(f, args, None)?;
    let Some(o) = new.as_obj().filter(|o| matches!(vm.heap.kind(*o), Kind::Typed(_))) else {
        return Err(vm.type_error("the constructor has not made a typed array"));
    };
    let Some(v) = vm.view(o) else { return Err(lost(vm)) };
    if n.is_some_and(|n| v.len < n) {
        return Err(vm.type_error("the new typed array is too short"));
    }
    Ok(v)
}

/// An array like `v`, made by its species.
fn create_like(vm: &mut Vm, v: View, n: usize) -> Res<View> {
    match vm.species(v.o, proto_of(v.e))? {
        None => {
            let o = make(vm, v.e, n)?;
            vm.view(o).ok_or_else(|| lost(vm))
        }
        Some(f) => {
            let new = create(vm, &f, &[Value::from(n)], Some(n))?;
            same_content(vm, v, new)
        }
    }
}

fn same_content(vm: &mut Vm, v: View, new: View) -> Res<View> {
    if v.e.is_big() == new.e.is_big() {
        return Ok(new);
    }
    Err(vm.type_error("Cannot mix BigInt and other types, use explicit conversions"))
}

fn from(vm: &mut Vm, c: Call) -> Res {
    let (this, source, f, receiver) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    if !vm.is_constructor(&this) {
        return Err(vm.type_error("this is not a constructor"));
    }
    if !f.is_undefined() && !vm.is_callable(&f) {
        return Err(vm.type_error("the function to map with is not a function"));
    }
    let iterate = if source.is_nullish() { Value::Undefined } else { vm.get_v(&source, k::ITERATOR)? };
    let list = if iterate.is_nullish() { None } else { Some(collect(vm, &source, iterate)?) };
    let o = vm.to_object(&source)?;
    let n = match &list {
        Some(l) => l.len(),
        None => vm.length(o)?,
    };
    let new = create(vm, &this, &[Value::from(n)], Some(n))?.o;
    for i in 0..n {
        let mut v = match &list {
            Some(l) => l[i].clone(),
            None => vm.get_index(o, i)?,
        };
        if !f.is_undefined() {
            v = vm.call(&f, receiver.clone(), &[v, Value::from(i)])?;
        }
        vm.typed_set(new, i, &v)?;
    }
    Ok(Value::Obj(new))
}

fn of(vm: &mut Vm, c: Call) -> Res {
    let (this, all) = (vm.this(c), vm.args(c).to_vec());
    if !vm.is_constructor(&this) {
        return Err(vm.type_error("this is not a constructor"));
    }
    let new = create(vm, &this, &[Value::from(all.len())], Some(all.len()))?.o;
    for (i, v) in all.iter().enumerate() {
        vm.typed_set(new, i, v)?;
    }
    Ok(Value::Obj(new))
}

// ---- Methods ----

fn at(vm: &mut Vm, c: Call) -> Res {
    let (v, i) = (this_view(vm, c)?, vm.arg(c, 0));
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { v.len as f64 + i } else { i };
    if i < 0.0 || i >= v.len as f64 {
        return Ok(Value::Undefined);
    }
    Ok(at_or_undefined(vm, v.o, i as usize))
}

fn iterator(vm: &mut Vm, c: Call, kind: IterKind) -> Res {
    let v = this_view(vm, c)?;
    Ok(vm.new_iterator(v.o, kind))
}

/// Calls the function in the first argument with everything, until `f` says
/// that this is enough.
fn each(vm: &mut Vm, c: Call, backwards: bool, mut f: impl FnMut(&mut Vm, bool, usize, Value) -> bool) -> Res<()> {
    let v = this_view(vm, c)?;
    let (g, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    vm.many_calls(&g, this, |vm, calls| {
        for i in 0..v.len {
            let i = if backwards { v.len - 1 - i } else { i };
            let x = at_or_undefined(vm, v.o, i);
            let r = vm.call_next(calls, &[x.clone(), Value::from(i), Value::Obj(v.o)])?.truthy();
            if !f(vm, r, i, x) {
                break;
            }
        }
        Ok(())
    })
}

fn find(vm: &mut Vm, c: Call, backwards: bool, wants_index: bool) -> Res {
    let mut found = if wants_index { Value::Num(-1.0) } else { Value::Undefined };
    each(vm, c, backwards, |_, r, i, x| {
        if r {
            found = if wants_index { Value::from(i) } else { x };
        }
        !r
    })?;
    Ok(found)
}

fn filter(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let mut out = Vec::new();
    each(vm, c, false, |_, r, _, x| {
        if r {
            out.push(x);
        }
        true
    })?;
    let new = create_like(vm, v, out.len())?;
    for (i, x) in out.iter().enumerate() {
        vm.typed_set(new.o, i, x)?;
    }
    Ok(Value::Obj(new.o))
}

fn map(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    let new = create_like(vm, v, v.len)?;
    vm.many_calls(&f, this, |vm, calls| {
        for i in 0..v.len {
            let x = at_or_undefined(vm, v.o, i);
            let r = vm.call_next(calls, &[x, Value::from(i), Value::Obj(v.o)])?;
            vm.typed_set(new.o, i, &r)?;
        }
        Ok(())
    })?;
    Ok(Value::Obj(new.o))
}

fn reduce(vm: &mut Vm, c: Call, backwards: bool) -> Res {
    let v = this_view(vm, c)?;
    let f = vm.callback(c, 0)?;
    let mut order = (0..v.len).map(|i| if backwards { v.len - 1 - i } else { i });
    let mut sum = if c.argc > 1 {
        vm.arg(c, 1)
    } else {
        match order.next() {
            Some(i) => at_or_undefined(vm, v.o, i),
            None => return Err(vm.type_error("Reduce of empty array with no initial value")),
        }
    };
    for i in order {
        let x = at_or_undefined(vm, v.o, i);
        sum = vm.call(&f, Value::Undefined, &[sum, x, Value::from(i), Value::Obj(v.o)])?;
    }
    Ok(sum)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Search {
    Includes,
    First,
    Last,
}

fn search(vm: &mut Vm, c: Call, how: Search) -> Res {
    let v = this_view(vm, c)?;
    let (want, from) = (vm.arg(c, 0), vm.arg(c, 1));
    let n = v.len;
    let nothing = if how == Search::Includes { Value::Bool(false) } else { Value::Num(-1.0) };
    if n == 0 {
        return Ok(nothing);
    }
    let found = if how == Search::Last {
        let from = if c.argc > 1 { vm.to_integer(&from)? } else { n as f64 - 1.0 };
        let last = if from < 0.0 { n as f64 + from } else { from.min(n as f64 - 1.0) };
        if last < 0.0 {
            return Ok(nothing);
        }
        (0..=last as usize).rev().find(|i| vm.typed_get(v.o, *i).is_some_and(|x| x.strict_eq(&want)))
    } else {
        let from = vm.to_position(&from, n, 0)?;
        match how {
            // What is gone counts as `undefined` here.
            Search::Includes => (from..n).find(|i| at_or_undefined(vm, v.o, *i).same_value_zero(&want)),
            _ => (from..n).find(|i| vm.typed_get(v.o, *i).is_some_and(|x| x.strict_eq(&want))),
        }
    };
    Ok(match (found, how) {
        (Some(_), Search::Includes) => Value::Bool(true),
        (Some(i), _) => Value::from(i),
        (None, _) => nothing,
    })
}

fn join(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let s = vm.arg(c, 0);
    let s = if s.is_undefined() { Str::new(",") } else { vm.to_str(&s)? };
    let mut out = Str::default();
    for i in 0..v.len {
        vm.breathe()?;
        if i > 0 {
            out = vm.concat(&out, &s)?;
        }
        if let Some(x) = vm.typed_get(v.o, i) {
            let x = vm.to_str(&x)?;
            out = vm.concat(&out, &x)?;
        }
    }
    Ok(Value::Str(out))
}

fn to_locale_string(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let (comma, key) = (Str::new(","), vm.heap.key("toLocaleString"));
    let mut out = Str::default();
    for i in 0..v.len {
        vm.breathe()?;
        if i > 0 {
            out = vm.concat(&out, &comma)?;
        }
        if let Some(x) = vm.typed_get(v.o, i) {
            let x = vm.call_method(&x, key, &[])?;
            let x = vm.to_str(&x)?;
            out = vm.concat(&out, &x)?;
        }
    }
    Ok(Value::Str(out))
}

fn range(vm: &mut Vm, c: Call, first: usize, n: usize) -> Res<(usize, usize)> {
    let (a, b) = (vm.arg(c, first), vm.arg(c, first + 1));
    let a = vm.to_position(&a, n, 0)?;
    Ok((a, vm.to_position(&b, n, n)?))
}

fn fill(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let x = vm.arg(c, 0);
    let x = vm.typed_value(v.o, &x)?;
    let (a, b) = range(vm, c, 1, v.len)?;
    let Some(now) = vm.view(v.o) else { return Err(lost(vm)) };
    for i in a..b.min(now.len) {
        vm.typed_store(v.o, i, &x);
    }
    Ok(Value::Obj(v.o))
}

fn copy_within(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let to = vm.arg(c, 0);
    let to = vm.to_position(&to, v.len, 0)?;
    let (from, end) = range(vm, c, 1, v.len)?;
    let count = end.saturating_sub(from).min(v.len - to);
    if count > 0 {
        let Some(now) = vm.view(v.o) else { return Err(lost(vm)) };
        let size = v.e.size();
        let end = (from + count).min(now.len);
        let bytes = vm.copy_out(v.buffer, v.offset + from * size, v.offset + end * size);
        let fits = now.len.saturating_sub(to).min(end.saturating_sub(from)) * size;
        vm.copy_in(v.buffer, v.offset + to * size, &bytes[..fits.min(bytes.len())]);
    }
    Ok(Value::Obj(v.o))
}

fn reverse(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let mut all = items(vm, v.o, v.len);
    all.reverse();
    for (i, x) in all.iter().enumerate() {
        vm.typed_store(v.o, i, x);
    }
    Ok(Value::Obj(v.o))
}

fn set(vm: &mut Vm, c: Call) -> Res {
    let o = this_typed(vm, c)?;
    let (source, at) = (vm.arg(c, 0), vm.arg(c, 1));
    let at = vm.to_integer(&at)?;
    if at < 0.0 {
        return Err(vm.range_error("offset is out of bounds"));
    }
    let outside = |vm: &mut Vm| vm.range_error("offset is out of bounds");
    if let Value::Obj(s) = source
        && let Kind::Typed(_) = vm.heap.kind(s)
    {
        let (Some(to), Some(from)) = (vm.view(o), vm.view(s)) else { return Err(lost(vm)) };
        same_content(vm, to, from)?;
        if from.len as f64 + at > to.len as f64 {
            return Err(outside(vm));
        }
        copy(vm, from, o, at as usize);
        return Ok(Value::Undefined);
    }
    let Some(to) = vm.view(o) else { return Err(lost(vm)) };
    let from = vm.to_object(&source)?;
    let n = vm.length(from)?;
    if n as f64 + at > to.len as f64 {
        return Err(outside(vm));
    }
    for i in 0..n {
        let v = vm.get_index(from, i)?;
        vm.typed_set(o, at as usize + i, &v)?;
    }
    Ok(Value::Undefined)
}

fn subarray(vm: &mut Vm, c: Call) -> Res {
    let o = this_typed(vm, c)?;
    let (n, (a, b)) = (length_now(vm, o), (vm.arg(c, 0), vm.arg(c, 1)));
    let a = vm.to_position(&a, n, 0)?;
    let Kind::Typed(t) = vm.heap.kind(o) else { return Ok(Value::Undefined) };
    let (buffer, e, offset, tracks) = (t.buffer, t.element, t.offset, t.declared.is_none());
    let len = if tracks && b.is_undefined() { None } else { Some(vm.to_position(&b, n, n)?.saturating_sub(a)) };
    let from = offset + a * e.size();
    let Some(f) = vm.species(o, proto_of(e))? else {
        // The same checks as in the constructor.
        let Some(total) = vm.buffer_len(buffer) else { return Err(lost(vm)) };
        if from + len.unwrap_or(0) * e.size() > total {
            return Err(vm.range_error("Invalid typed array length"));
        }
        let t = vm.new_view(buffer, e, from, len);
        return Ok(Value::Obj(vm.new_object(proto_of(e), Kind::Typed(t))));
    };
    let mut args = vec![Value::Obj(buffer), Value::from(from)];
    args.extend(len.map(Value::from));
    let new = create(vm, &f, &args, None)?;
    if new.e.is_big() != e.is_big() {
        return Err(vm.type_error("Cannot mix BigInt and other types, use explicit conversions"));
    }
    Ok(Value::Obj(new.o))
}

fn slice(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let (a, b) = range(vm, c, 0, v.len)?;
    let n = b.saturating_sub(a);
    let new = create_like(vm, v, n)?;
    if n == 0 {
        return Ok(Value::Obj(new.o));
    }
    let Some(now) = vm.view(v.o) else { return Err(lost(vm)) };
    let end = b.min(now.len);
    if new.e != v.e {
        for i in a..end {
            let x = at_or_undefined(vm, v.o, i);
            vm.typed_store(new.o, i - a, &x);
        }
        return Ok(Value::Obj(new.o));
    }
    let size = v.e.size();
    let (from, to) = (v.offset + a * size, v.offset + end.max(a) * size);
    if new.buffer == v.buffer {
        // Byte by byte, as the ranges may overlap.
        for i in 0..to - from {
            if let Some(x) = vm.load(v.buffer, from + i, Element::U8, true) {
                vm.store(new.buffer, new.offset + i, Element::U8, &x, true);
            }
        }
    } else {
        let bytes = vm.copy_out(v.buffer, from, to);
        vm.copy_in(new.buffer, new.offset, &bytes);
    }
    Ok(Value::Obj(new.o))
}

fn sorted(vm: &mut Vm, o: Obj, n: usize, f: &Value) -> Res<Vec<Value>> {
    let mut all = items(vm, o, n);
    if !f.is_undefined() {
        return super::array::sort_items(vm, all, f);
    }
    all.sort_by(|a, b| match (a, b) {
        (Value::Num(a), Value::Num(b)) => match (a.is_nan(), b.is_nan()) {
            (false, false) => a.total_cmp(b),
            (a, b) => a.cmp(&b),
        },
        (Value::BigInt(a), Value::BigInt(b)) => a.cmp(b),
        _ => Ordering::Equal,
    });
    Ok(all)
}

fn comparator(vm: &mut Vm, c: Call) -> Res {
    let f = vm.arg(c, 0);
    if f.is_undefined() || vm.is_callable(&f) {
        return Ok(f);
    }
    Err(vm.type_error("The comparison function must be either a function or undefined"))
}

fn sort(vm: &mut Vm, c: Call) -> Res {
    let f = comparator(vm, c)?;
    let v = this_view(vm, c)?;
    for (i, x) in sorted(vm, v.o, v.len, &f)?.iter().enumerate() {
        vm.typed_store(v.o, i, x);
    }
    Ok(Value::Obj(v.o))
}

fn filled(vm: &mut Vm, e: Element, all: &[Value]) -> Res {
    let o = make(vm, e, all.len())?;
    for (i, x) in all.iter().enumerate() {
        vm.typed_store(o, i, x);
    }
    Ok(Value::Obj(o))
}

fn to_sorted(vm: &mut Vm, c: Call) -> Res {
    let f = comparator(vm, c)?;
    let v = this_view(vm, c)?;
    let all = sorted(vm, v.o, v.len, &f)?;
    filled(vm, v.e, &all)
}

fn to_reversed(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let mut all = items(vm, v.o, v.len);
    all.reverse();
    filled(vm, v.e, &all)
}

fn with(vm: &mut Vm, c: Call) -> Res {
    let v = this_view(vm, c)?;
    let (i, x) = (vm.arg(c, 0), vm.arg(c, 1));
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { v.len as f64 + i } else { i };
    let x = vm.typed_value(v.o, &x)?;
    if i < 0.0 || i >= length_now(vm, v.o) as f64 {
        return Err(vm.range_error("Invalid typed array index"));
    }
    let o = make(vm, v.e, v.len)?;
    for n in 0..v.len {
        let y = if n == i as usize { x.clone() } else { at_or_undefined(vm, v.o, n) };
        vm.typed_set(o, n, &y)?;
    }
    Ok(Value::Obj(o))
}

// ---- Bytes as text ----

struct Options {
    url: bool,
    /// What to do with the last few characters.
    last: Last,
    omits_padding: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    Loose,
    Strict,
    Stop,
}

fn options(vm: &mut Vm, v: &Value, reads: bool) -> Res<Options> {
    let mut out = Options { url: false, last: Last::Loose, omits_padding: false };
    let o = match v {
        Value::Undefined => return Ok(out),
        Value::Obj(o) => *o,
        _ => return Err(vm.type_error("the options must be an object")),
    };
    let get = |vm: &mut Vm, name: &str| -> Res {
        let key: Key = vm.heap.key(name);
        vm.get(o, key)
    };
    let wrong = |vm: &mut Vm, name: &str| vm.type_error(&format!("invalid value for {name}"));
    match get(vm, "alphabet")? {
        Value::Undefined => {}
        Value::Str(s) if s.is("base64") => {}
        Value::Str(s) if s.is("base64url") => out.url = true,
        _ => return Err(wrong(vm, "alphabet")),
    }
    if reads {
        out.last = match get(vm, "lastChunkHandling")? {
            Value::Undefined => Last::Loose,
            Value::Str(s) if s.is("loose") => Last::Loose,
            Value::Str(s) if s.is("strict") => Last::Strict,
            Value::Str(s) if s.is("stop-before-partial") => Last::Stop,
            _ => return Err(wrong(vm, "lastChunkHandling")),
        };
    } else {
        out.omits_padding = get(vm, "omitPadding")?.truthy();
    }
    Ok(out)
}

/// What was read, how many characters that took, and whether the rest is wrong.
type Decoded = (Vec<u8>, usize, bool);

/// Adds the bytes of `count` characters. False if there are bits that belong
/// to none of them, and that matters.
fn put_chunk(out: &mut Vec<u8>, chunk: u32, count: u32, strict: bool) -> bool {
    let extra = match count {
        2 => chunk & 15,
        3 => chunk & 3,
        _ => 0,
    };
    if strict && extra != 0 {
        return false;
    }
    let bits = chunk << (6 * (4 - count));
    out.extend(&bits.to_be_bytes()[1..count as usize]);
    true
}

fn decode_base64(s: &Str, o: &Options, max: usize) -> Decoded {
    let mut out = Vec::new();
    if max == 0 {
        return (out, 0, false);
    }
    let units: Vec<u16> = s.units().collect();
    let is_space = |u: u16| matches!(u, 9 | 10 | 12 | 13 | 32);
    let skip = |mut i: usize| {
        while units.get(i).is_some_and(|u| is_space(*u)) {
            i += 1;
        }
        i
    };
    let (mut read, mut i, mut chunk, mut count) = (0, 0, 0u32, 0);
    loop {
        i = skip(i);
        let Some(u) = units.get(i).copied() else {
            if count == 0 {
                return (out, units.len(), false);
            }
            if o.last == Last::Stop {
                return (out, read, false);
            }
            if o.last == Last::Strict || count == 1 {
                return (out, read, true);
            }
            put_chunk(&mut out, chunk, count, false);
            return (out, units.len(), false);
        };
        i += 1;
        if u == u16::from(b'=') {
            if count < 2 {
                return (out, read, true);
            }
            i = skip(i);
            if count == 2 {
                match units.get(i) {
                    None if o.last == Last::Stop => return (out, read, false),
                    Some(61) => i = skip(i + 1),
                    _ => return (out, read, true),
                }
            }
            if i < units.len() || !put_chunk(&mut out, chunk, count, o.last == Last::Strict) {
                return (out, read, true);
            }
            return (out, units.len(), false);
        }
        let digit = match u8::try_from(u).unwrap_or(0) {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'a'..=b'z' => c - b'a' + 26,
            c @ b'0'..=b'9' => c - b'0' + 52,
            b'+' if !o.url => 62,
            b'/' if !o.url => 63,
            b'-' if o.url => 62,
            b'_' if o.url => 63,
            _ => return (out, read, true),
        };
        if max - out.len() == 1 && count == 2 || max - out.len() == 2 && count == 3 {
            return (out, read, false);
        }
        chunk = chunk << 6 | u32::from(digit);
        count += 1;
        if count == 4 {
            put_chunk(&mut out, chunk, 4, false);
            (chunk, count, read) = (0, 0, i);
            if out.len() == max {
                return (out, read, false);
            }
        }
    }
}

fn decode_hex(s: &Str, max: usize) -> Decoded {
    let units: Vec<u16> = s.units().collect();
    let mut out = Vec::new();
    if !units.len().is_multiple_of(2) {
        return (out, 0, true);
    }
    let digit = |u: u16| char::from_u32(u32::from(u)).and_then(|c| c.to_digit(16));
    for pair in units.chunks(2) {
        if out.len() == max {
            break;
        }
        let (Some(a), Some(b)) = (digit(pair[0]), digit(pair[1])) else {
            return (out.clone(), out.len() * 2, true);
        };
        out.push((a * 16 + b) as u8);
    }
    let read = out.len() * 2;
    (out, read, false)
}

fn text_argument(vm: &mut Vm, c: Call) -> Res<Str> {
    match vm.arg(c, 0) {
        Value::Str(s) => Ok(s),
        _ => Err(vm.type_error("a string is needed here")),
    }
}

fn new_bytes(vm: &mut Vm, (bytes, _, failed): Decoded) -> Res {
    if failed {
        return Err(vm.syntax_error("the text is not valid"));
    }
    let n = bytes.len();
    let b = vm.new_object(Proto::ArrayBuffer, Kind::Buffer(bytes.into()));
    let t = vm.new_view(b, Element::U8, 0, Some(n));
    Ok(Value::Obj(vm.new_object(Proto::U8, Kind::Typed(t))))
}

fn from_base64(vm: &mut Vm, c: Call) -> Res {
    let s = text_argument(vm, c)?;
    let o = vm.arg(c, 1);
    let o = options(vm, &o, true)?;
    new_bytes(vm, decode_base64(&s, &o, usize::MAX))
}

fn from_hex(vm: &mut Vm, c: Call) -> Res {
    let s = text_argument(vm, c)?;
    new_bytes(vm, decode_hex(&s, usize::MAX))
}

fn this_bytes(vm: &mut Vm, c: Call) -> Res<Obj> {
    let o = this_typed(vm, c)?;
    if vm.typed(o).is_some_and(|t| t.1 == Element::U8) { Ok(o) } else { Err(vm.wrong_this("Method of Uint8Array")) }
}

fn put_bytes(vm: &mut Vm, v: View, (bytes, read, failed): Decoded) -> Res {
    vm.copy_in(v.buffer, v.offset, &bytes);
    if failed {
        return Err(vm.syntax_error("the text is not valid"));
    }
    let out = vm.plain_object();
    for (name, n) in [("read", read), ("written", bytes.len())] {
        let key = vm.heap.key(name);
        vm.set(out, key, Value::from(n))?;
    }
    Ok(Value::Obj(out))
}

fn set_from_base64(vm: &mut Vm, c: Call) -> Res {
    let o = this_bytes(vm, c)?;
    let s = text_argument(vm, c)?;
    let how = vm.arg(c, 1);
    let how = options(vm, &how, true)?;
    let Some(v) = vm.view(o) else { return Err(lost(vm)) };
    put_bytes(vm, v, decode_base64(&s, &how, v.len))
}

fn set_from_hex(vm: &mut Vm, c: Call) -> Res {
    let o = this_bytes(vm, c)?;
    let s = text_argument(vm, c)?;
    let Some(v) = vm.view(o) else { return Err(lost(vm)) };
    put_bytes(vm, v, decode_hex(&s, v.len))
}

fn to_base64(vm: &mut Vm, c: Call) -> Res {
    let o = this_bytes(vm, c)?;
    let how = vm.arg(c, 0);
    let how = options(vm, &how, false)?;
    let Some(v) = vm.view(o) else { return Err(lost(vm)) };
    let digits: &[u8; 64] = if how.url {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let mut out = Vec::new();
    for three in vm.copy_out(v.buffer, v.offset, v.offset + v.len).chunks(3) {
        let bits = three.iter().enumerate().fold(0, |sum, (i, b)| sum | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= three.len() {
                out.push(digits[(bits >> (18 - 6 * i) & 63) as usize]);
            } else if !how.omits_padding {
                out.push(b'=');
            }
        }
    }
    Ok(Value::Str(Str::latin(out)))
}

fn to_hex(vm: &mut Vm, c: Call) -> Res {
    let o = this_bytes(vm, c)?;
    let Some(v) = vm.view(o) else { return Err(lost(vm)) };
    let bytes = vm.copy_out(v.buffer, v.offset, v.offset + v.len);
    let digit = |n: u8| b"0123456789abcdef"[usize::from(n)];
    Ok(Value::Str(Str::latin(bytes.iter().flat_map(|b| [digit(b >> 4), digit(b & 15)]).collect::<Vec<u8>>())))
}
