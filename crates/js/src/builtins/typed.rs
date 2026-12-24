use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};

const MAX_BYTES: f64 = (1u64 << 30) as f64;

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("ArrayBuffer", 1, new_buffer, Proto::ArrayBuffer);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.method(c, "isView", 1, |vm, c| {
        let v = vm.arg(c, 0);
        Ok(Value::Bool(v.as_obj().is_some_and(|o| matches!(vm.heap.kind(o), Kind::Typed(_) | Kind::DataView(_)))))
    });
    let p = vm.proto(Proto::ArrayBuffer);
    let key = vm.heap.key("length");
    if let Some(s) = vm.heap.find(p, key)
        && let Value::Accessor(Some(f), _) = s.value
    {
        vm.known.insert(f, crate::jit::Known::TypedLen);
    }
    vm.getter(p, "byteLength", |vm, c| this_buffer(vm, c).map(|b| Value::from(b.1)));
    vm.method(p, "slice", 2, |vm, c| {
        let (o, n) = this_buffer(vm, c)?;
        let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
        let a = vm.to_position(&a, n, 0)?;
        let b = vm.to_position(&b, n, n)?.max(a);
        let bytes = bytes(vm, o)[a..b].to_vec();
        Ok(Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(bytes))))
    });
    vm.tag(p, "ArrayBuffer");

    let p = vm.proto(Proto::TypedArray);
    let base = vm.constructor_for(
        "TypedArray",
        0,
        |vm, _| Err(vm.type_error("Abstract class TypedArray not directly constructable")),
        p,
    );
    vm.accessor(base, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.methods(base, &[("from", 1, from), ("of", 0, of)]);
    vm.getter(p, "length", |vm, c| this_typed(vm, c).map(|t| Value::from(t.4)));
    vm.getter(p, "byteLength", |vm, c| this_typed(vm, c).map(|t| Value::from(t.4 * t.2.size())));
    vm.getter(p, "byteOffset", |vm, c| this_typed(vm, c).map(|t| Value::from(t.3)));
    vm.getter(p, "buffer", |vm, c| this_typed(vm, c).map(|t| Value::Obj(t.1)));
    vm.accessor(
        p,
        k::TO_STRING_TAG,
        "[Symbol.toStringTag]",
        |vm, c| {
            Ok(match this_typed(vm, c) {
                Ok(t) => Value::str(name(vm, t.0)),
                Err(_) => Value::Undefined,
            })
        },
        None,
    );
    vm.methods(
        p,
        &[
            ("set", 1, set),
            ("subarray", 2, subarray),
            ("slice", 2, slice),
            ("fill", 1, fill),
            ("sort", 1, sort),
            ("map", 1, map),
            ("filter", 1, filter),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("with", 2, with),
        ],
    );
    // The rest works like that of arrays.
    let array = vm.proto(Proto::Array);
    for n in [
        "at",
        "copyWithin",
        "entries",
        "every",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "forEach",
        "includes",
        "indexOf",
        "join",
        "keys",
        "lastIndexOf",
        "reduce",
        "reduceRight",
        "reverse",
        "some",
        "toLocaleString",
        "toString",
        "values",
    ] {
        let key = vm.heap.key(n);
        if let Some(s) = vm.heap.find(array, key) {
            vm.define_hidden(p, key, s.value.clone());
            if n == "values" {
                vm.define_hidden(p, k::ITERATOR, s.value);
            }
        }
    }
    let all: [(&str, Proto, Element, Native); 11] = [
        ("Int8Array", Proto::I8, Element::I8, |vm, c| construct(vm, c, Element::I8)),
        ("Uint8Array", Proto::U8, Element::U8, |vm, c| construct(vm, c, Element::U8)),
        ("Uint8ClampedArray", Proto::U8Clamped, Element::U8Clamped, |vm, c| construct(vm, c, Element::U8Clamped)),
        ("Int16Array", Proto::I16, Element::I16, |vm, c| construct(vm, c, Element::I16)),
        ("Uint16Array", Proto::U16, Element::U16, |vm, c| construct(vm, c, Element::U16)),
        ("Int32Array", Proto::I32, Element::I32, |vm, c| construct(vm, c, Element::I32)),
        ("Uint32Array", Proto::U32, Element::U32, |vm, c| construct(vm, c, Element::U32)),
        ("Float32Array", Proto::F32, Element::F32, |vm, c| construct(vm, c, Element::F32)),
        ("Float64Array", Proto::F64, Element::F64, |vm, c| construct(vm, c, Element::F64)),
        ("BigInt64Array", Proto::I64, Element::I64, |vm, c| construct(vm, c, Element::I64)),
        ("BigUint64Array", Proto::U64, Element::U64, |vm, c| construct(vm, c, Element::U64)),
    ];
    for (name, proto, e, f) in all {
        let c = vm.constructor(name, 3, f, proto);
        vm.heap.set_proto(c, Some(base));
        let p = vm.proto(proto);
        for o in [c, p] {
            vm.constant(o, "BYTES_PER_ELEMENT", Value::from(e.size()));
        }
    }

    vm.constructor("DataView", 1, new_view, Proto::DataView);
    let p = vm.proto(Proto::DataView);
    vm.tag(p, "DataView");
    vm.getter(p, "buffer", |vm, c| this_view(vm, c).map(|t| Value::Obj(t.0)));
    vm.getter(p, "byteOffset", |vm, c| this_view(vm, c).map(|t| Value::from(t.1)));
    vm.getter(p, "byteLength", |vm, c| this_view(vm, c).map(|t| Value::from(t.2)));
    macro_rules! views {
        ($($get:literal $set:literal $e:ident),+ $(,)?) => {
            $(
                vm.method(p, $get, 1, |vm, c| view_get(vm, c, Element::$e));
                vm.method(p, $set, 2, |vm, c| view_set(vm, c, Element::$e));
            )+
        };
    }
    views! {
        "getInt8" "setInt8" I8, "getUint8" "setUint8" U8, "getInt16" "setInt16" I16, "getUint16" "setUint16" U16,
        "getInt32" "setInt32" I32, "getUint32" "setUint32" U32, "getFloat32" "setFloat32" F32,
        "getFloat64" "setFloat64" F64, "getBigInt64" "setBigInt64" I64, "getBigUint64" "setBigUint64" U64,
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
        Element::F32 => Proto::F32,
        Element::F64 => Proto::F64,
        Element::I64 => Proto::I64,
        Element::U64 => Proto::U64,
    }
}

fn name(vm: &Vm, o: Obj) -> &'static str {
    match vm.typed(o).map(|t| t.1) {
        Some(Element::I8) => "Int8Array",
        Some(Element::U8) => "Uint8Array",
        Some(Element::U8Clamped) => "Uint8ClampedArray",
        Some(Element::I16) => "Int16Array",
        Some(Element::U16) => "Uint16Array",
        Some(Element::I32) => "Int32Array",
        Some(Element::U32) => "Uint32Array",
        Some(Element::F32) => "Float32Array",
        Some(Element::F64) => "Float64Array",
        Some(Element::I64) => "BigInt64Array",
        _ => "BigUint64Array",
    }
}

fn bytes(vm: &Vm, o: Obj) -> &[u8] {
    if let Kind::Buffer(b) = vm.heap.kind(o) { b } else { &[] }
}

fn this_buffer(vm: &mut Vm, c: Call) -> Res<(Obj, usize)> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Buffer(b) = vm.heap.kind(o)
    {
        return Ok((o, b.len()));
    }
    Err(vm.wrong_this("Method of ArrayBuffer"))
}

fn allocate(vm: &mut Vm, n: usize) -> Res<Obj> {
    if n as f64 > MAX_BYTES {
        return Err(vm.range_error("Array buffer allocation failed"));
    }
    Ok(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(vec![0; n])))
}

fn new_buffer(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "ArrayBuffer")?;
    let n = index(vm, c, 0)?;
    if n as f64 > MAX_BYTES {
        return Err(vm.range_error("Array buffer allocation failed"));
    }
    vm.new_for(c, Proto::ArrayBuffer, Kind::Buffer(vec![0; n])).map(Value::Obj)
}

fn index(vm: &mut Vm, c: Call, i: usize) -> Res<usize> {
    let v = vm.arg(c, i);
    let n = vm.to_integer(&v)?;
    if !(0.0..=9007199254740991.0).contains(&n) {
        return Err(vm.range_error("Invalid typed array length"));
    }
    Ok(n as usize)
}

/// The array, its buffer, type, offset and length.
fn this_typed(vm: &mut Vm, c: Call) -> Res<(Obj, Obj, Element, usize, usize)> {
    if let Value::Obj(o) = vm.this(c)
        && let Some((b, e, offset, n)) = vm.typed(o)
    {
        return Ok((o, b, e, offset, n));
    }
    Err(vm.wrong_this("Method of typed array"))
}

fn make(vm: &mut Vm, e: Element, items: &[Value]) -> Res<Obj> {
    let b = allocate(vm, items.len() * e.size())?;
    let t = Typed { buffer: b, element: e, offset: 0, length: items.len() };
    let o = vm.new_object(proto_of(e), Kind::Typed(Box::new(t)));
    for (i, v) in items.iter().enumerate() {
        vm.typed_set(o, i, v)?;
    }
    Ok(o)
}

fn construct(vm: &mut Vm, c: Call, e: Element) -> Res {
    if c.new_target.is_none() {
        return Err(vm.type_error("Constructor of a typed array requires 'new'"));
    }
    let first = vm.arg(c, 0);
    let mut items = Vec::new();
    let (buffer, offset, length) = match first {
        Value::Obj(o) => {
            if let Kind::Buffer(b) = vm.heap.kind(o) {
                let total = b.len();
                let offset = index(vm, c, 1)?;
                if offset % e.size() != 0 {
                    return Err(vm.range_error(&format!("start offset should be a multiple of {}", e.size())));
                }
                let length = if vm.arg(c, 2).is_undefined() {
                    if (total.wrapping_sub(offset)) % e.size() != 0 && offset <= total {
                        return Err(vm.range_error(&format!("byte length should be a multiple of {}", e.size())));
                    }
                    total.checked_sub(offset).map(|n| n / e.size())
                } else {
                    let n = index(vm, c, 2)?;
                    n.checked_mul(e.size()).and_then(|b| b.checked_add(offset)).filter(|end| *end <= total).map(|_| n)
                };
                let Some(length) = length else {
                    return Err(vm.range_error("Start offset is outside the bounds of the buffer"));
                };
                (o, offset, length)
            } else {
                items = if vm.typed(o).is_none() && !vm.get(o, k::ITERATOR)?.is_nullish() {
                    vm.collect_items(&first)?
                } else {
                    let n = if let Some(t) = vm.typed(o) { t.3 } else { vm.length(o)? };
                    (0..n).map(|i| vm.get_index(o, i)).collect::<Res<_>>()?
                };
                (allocate(vm, items.len() * e.size())?, 0, items.len())
            }
        }
        _ => {
            let n = index(vm, c, 0)?;
            (allocate(vm, n.saturating_mul(e.size()))?, 0, n)
        }
    };
    let o = vm.new_for(c, proto_of(e), Kind::Typed(Box::new(Typed { buffer, element: e, offset, length })))?;
    for (i, v) in items.iter().enumerate() {
        vm.typed_set(o, i, v)?;
    }
    Ok(Value::Obj(o))
}

fn from(vm: &mut Vm, c: Call) -> Res {
    let (this, source, f, receiver) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let mut items = if vm.get_v(&source, k::ITERATOR)?.is_nullish() {
        let o = vm.to_object(&source)?;
        vm.list(&Value::Obj(o))?
    } else {
        vm.collect_items(&source)?
    };
    if vm.is_callable(&f) {
        for (i, v) in items.iter_mut().enumerate() {
            *v = vm.call(&f, receiver.clone(), &[v.clone(), Value::from(i)])?;
        }
    }
    let list = vm.new_array(items);
    vm.construct(&this, &[Value::Obj(list)], None)
}

fn of(vm: &mut Vm, c: Call) -> Res {
    let (this, items) = (vm.this(c), vm.args(c).to_vec());
    let list = vm.new_array(items);
    vm.construct(&this, &[Value::Obj(list)], None)
}

fn items(vm: &Vm, o: Obj, n: usize) -> Vec<Value> {
    (0..n).map(|i| vm.typed_get(o, i).unwrap_or_default()).collect()
}

fn set(vm: &mut Vm, c: Call) -> Res {
    let (o, _, _, _, n) = this_typed(vm, c)?;
    let (source, at) = (vm.arg(c, 0), index(vm, c, 1)?);
    let from = vm.to_object(&source)?;
    let new = match vm.typed(from) {
        Some(t) => items(vm, from, t.3),
        None => vm.list(&Value::Obj(from))?,
    };
    if at + new.len() > n {
        return Err(vm.range_error("offset is out of bounds"));
    }
    for (i, v) in new.iter().enumerate() {
        vm.typed_set(o, at + i, v)?;
    }
    Ok(Value::Undefined)
}

fn range(vm: &mut Vm, c: Call, n: usize) -> Res<(usize, usize)> {
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, n, 0)?;
    Ok((a, vm.to_position(&b, n, n)?.max(a)))
}

fn subarray(vm: &mut Vm, c: Call) -> Res {
    let (o, buffer, e, offset, n) = this_typed(vm, c)?;
    let (a, b) = range(vm, c, n)?;
    let proto = vm.get_proto(o)?;
    let t = Typed { buffer, element: e, offset: offset + a * e.size(), length: b - a };
    Ok(Value::Obj(vm.alloc(proto, Kind::Typed(Box::new(t)))))
}

fn slice(vm: &mut Vm, c: Call) -> Res {
    let (o, buffer, e, offset, n) = this_typed(vm, c)?;
    let (a, b) = range(vm, c, n)?;
    let data = bytes(vm, buffer)[offset + a * e.size()..offset + b * e.size()].to_vec();
    let proto = vm.get_proto(o)?;
    let buffer = vm.new_object(Proto::ArrayBuffer, Kind::Buffer(data));
    let t = Typed { buffer, element: e, offset: 0, length: b - a };
    Ok(Value::Obj(vm.alloc(proto, Kind::Typed(Box::new(t)))))
}

fn fill(vm: &mut Vm, c: Call) -> Res {
    let (o, _, _, _, n) = this_typed(vm, c)?;
    let (v, a, b) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let v = vm.typed_value(o, &v)?;
    let a = vm.to_position(&a, n, 0)?;
    let b = vm.to_position(&b, n, n)?;
    for i in a..b {
        vm.typed_store(o, i, &v);
    }
    Ok(Value::Obj(o))
}

fn sorted(vm: &mut Vm, o: Obj, n: usize, f: &Value) -> Res<Vec<Value>> {
    let mut all = items(vm, o, n);
    if !f.is_undefined() {
        return super::array::sort_items(vm, all, f);
    }
    all.sort_by(|a, b| match (a, b) {
        (Value::Num(a), Value::Num(b)) => a.total_cmp(b),
        (Value::BigInt(a), Value::BigInt(b)) => a.cmp(b),
        _ => std::cmp::Ordering::Equal,
    });
    Ok(all)
}

fn sort(vm: &mut Vm, c: Call) -> Res {
    let (o, _, _, _, n) = this_typed(vm, c)?;
    let f = vm.arg(c, 0);
    for (i, v) in sorted(vm, o, n, &f)?.iter().enumerate() {
        vm.typed_store(o, i, v);
    }
    Ok(Value::Obj(o))
}

fn to_sorted(vm: &mut Vm, c: Call) -> Res {
    let (o, _, e, _, n) = this_typed(vm, c)?;
    let f = vm.arg(c, 0);
    let all = sorted(vm, o, n, &f)?;
    make(vm, e, &all).map(Value::Obj)
}

fn to_reversed(vm: &mut Vm, c: Call) -> Res {
    let (o, _, e, _, n) = this_typed(vm, c)?;
    let mut all = items(vm, o, n);
    all.reverse();
    make(vm, e, &all).map(Value::Obj)
}

fn with(vm: &mut Vm, c: Call) -> Res {
    let (o, _, e, _, n) = this_typed(vm, c)?;
    let (i, v) = (vm.arg(c, 0), vm.arg(c, 1));
    let i = vm.to_integer(&i)?;
    let i = if i < 0.0 { n as f64 + i } else { i };
    if i < 0.0 || i >= n as f64 {
        return Err(vm.range_error("Invalid typed array index"));
    }
    let mut all = items(vm, o, n);
    all[i as usize] = vm.typed_value(o, &v)?;
    make(vm, e, &all).map(Value::Obj)
}

fn map(vm: &mut Vm, c: Call) -> Res {
    let (o, _, e, _, n) = this_typed(vm, c)?;
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    let mut out = items(vm, o, n);
    for (i, v) in out.iter_mut().enumerate() {
        let r = vm.call(&f, this.clone(), &[v.clone(), Value::from(i), Value::Obj(o)])?;
        *v = vm.typed_value(o, &r)?;
    }
    make(vm, e, &out).map(Value::Obj)
}

fn filter(vm: &mut Vm, c: Call) -> Res {
    let (o, _, e, _, n) = this_typed(vm, c)?;
    let (f, this) = (vm.callback(c, 0)?, vm.arg(c, 1));
    let mut out = Vec::new();
    for (i, v) in items(vm, o, n).into_iter().enumerate() {
        if vm.call(&f, this.clone(), &[v.clone(), Value::from(i), Value::Obj(o)])?.truthy() {
            out.push(v);
        }
    }
    make(vm, e, &out).map(Value::Obj)
}

// ---- DataView ----

fn new_view(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "DataView")?;
    let buffer = vm.arg(c, 0);
    let total = match &buffer {
        Value::Obj(o) if matches!(vm.heap.kind(*o), Kind::Buffer(_)) => bytes(vm, *o).len(),
        _ => return Err(vm.type_error("First argument to DataView constructor must be an ArrayBuffer")),
    };
    let offset = index(vm, c, 1)?;
    let length = if vm.arg(c, 2).is_undefined() { total.saturating_sub(offset) } else { index(vm, c, 2)? };
    if offset.saturating_add(length) > total {
        return Err(vm.range_error("Start offset is outside the bounds of the buffer"));
    }
    let Value::Obj(buffer) = buffer else { return Ok(Value::Undefined) };
    let t = Typed { buffer, element: Element::U8, offset, length };
    vm.new_for(c, Proto::DataView, Kind::DataView(Box::new(t))).map(Value::Obj)
}

fn this_view(vm: &mut Vm, c: Call) -> Res<(Obj, usize, usize)> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::DataView(t) = vm.heap.kind(o)
    {
        return Ok((t.buffer, t.offset, t.length));
    }
    Err(vm.wrong_this("Method of DataView"))
}

fn view_place(vm: &mut Vm, c: Call, e: Element) -> Res<(Obj, usize)> {
    let (b, offset, length) = this_view(vm, c)?;
    let i = index(vm, c, 0)?;
    if i.saturating_add(e.size()) > length {
        return Err(vm.range_error("Offset is outside the bounds of the DataView"));
    }
    Ok((b, offset + i))
}

fn view_get(vm: &mut Vm, c: Call, e: Element) -> Res {
    let (b, at) = view_place(vm, c, e)?;
    let little = vm.arg(c, 1).truthy();
    Ok(crate::typed::read(&bytes(vm, b)[at..], e, little))
}

fn view_set(vm: &mut Vm, c: Call, e: Element) -> Res {
    let (b, at) = view_place(vm, c, e)?;
    let (v, little) = (vm.arg(c, 1), vm.arg(c, 2).truthy());
    let v = if matches!(e, Element::I64 | Element::U64) {
        Value::BigInt(vm.to_bigint(&v)?)
    } else {
        Value::Num(vm.to_number(&v)?)
    };
    if let Kind::Buffer(b) = vm.heap.kind_mut(b) {
        crate::typed::write(&mut b[at..], e, &v, little);
    }
    Ok(Value::Undefined)
}
