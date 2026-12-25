//! `ArrayBuffer`, `SharedArrayBuffer`, `DataView` and `Atomics`.

use crate::object::*;
use crate::realm::{Proto, k};
use crate::typed::{MAX_BYTES, Shared, View};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("ArrayBuffer", 1, |vm, c| new_buffer(vm, c, false), Proto::ArrayBuffer);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.method(c, "isView", 1, |vm, c| {
        let v = vm.arg(c, 0);
        Ok(Value::Bool(v.as_obj().is_some_and(|o| matches!(vm.heap.kind(o), Kind::Typed(_) | Kind::DataView(_)))))
    });
    let p = vm.proto(Proto::ArrayBuffer);
    vm.getter(p, "byteLength", |vm, c| {
        let b = this_buffer(vm, c, false)?;
        Ok(Value::from(vm.buffer_len(b).unwrap_or(0)))
    });
    vm.getter(p, "maxByteLength", |vm, c| {
        let b = this_buffer(vm, c, false)?;
        let n = vm.buffer_len(b);
        Ok(Value::from(n.map_or(0, |n| vm.buffer_max(b).unwrap_or(n))))
    });
    vm.getter(p, "resizable", |vm, c| {
        let b = this_buffer(vm, c, false)?;
        Ok(Value::Bool(vm.is_resizable(b)))
    });
    vm.getter(p, "detached", |vm, c| {
        let b = this_buffer(vm, c, false)?;
        Ok(Value::Bool(vm.is_detached(b)))
    });
    vm.methods(
        p,
        &[
            ("slice", 2, |vm, c| slice(vm, c, false)),
            ("resize", 1, resize),
            ("transfer", 0, |vm, c| transfer(vm, c, true)),
            ("transferToFixedLength", 0, |vm, c| transfer(vm, c, false)),
        ],
    );
    vm.tag(p, "ArrayBuffer");

    let c = vm.constructor("SharedArrayBuffer", 1, |vm, c| new_buffer(vm, c, true), Proto::SharedArrayBuffer);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    let p = vm.proto(Proto::SharedArrayBuffer);
    vm.getter(p, "byteLength", |vm, c| {
        let b = this_buffer(vm, c, true)?;
        Ok(Value::from(vm.buffer_len(b).unwrap_or(0)))
    });
    vm.getter(p, "maxByteLength", |vm, c| {
        let b = this_buffer(vm, c, true)?;
        Ok(Value::from(vm.buffer_max(b).or(vm.buffer_len(b)).unwrap_or(0)))
    });
    vm.getter(p, "growable", |vm, c| {
        let b = this_buffer(vm, c, true)?;
        Ok(Value::Bool(vm.buffer_max(b).is_some()))
    });
    vm.methods(p, &[("slice", 2, |vm, c| slice(vm, c, true)), ("grow", 1, grow)]);
    vm.tag(p, "SharedArrayBuffer");

    vm.constructor("DataView", 1, new_view, Proto::DataView);
    let p = vm.proto(Proto::DataView);
    vm.tag(p, "DataView");
    vm.getter(p, "buffer", |vm, c| this_view(vm, c).map(|t| Value::Obj(t.0)));
    vm.getter(p, "byteOffset", |vm, c| view_size(vm, c, |t| t.offset));
    vm.getter(p, "byteLength", |vm, c| view_size(vm, c, |t| t.len));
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
        "getInt32" "setInt32" I32, "getUint32" "setUint32" U32, "getFloat16" "setFloat16" F16,
        "getFloat32" "setFloat32" F32, "getFloat64" "setFloat64" F64, "getBigInt64" "setBigInt64" I64,
        "getBigUint64" "setBigUint64" U64,
    }

    let o = vm.plain_object();
    vm.tag(o, "Atomics");
    vm.methods(
        o,
        &[
            ("add", 3, |vm, c| change(vm, c, |a, b| a.wrapping_add(b))),
            ("and", 3, |vm, c| change(vm, c, |a, b| a & b)),
            ("compareExchange", 4, compare_exchange),
            ("exchange", 3, |vm, c| change(vm, c, |_, b| b)),
            ("isLockFree", 1, |vm, c| {
                let n = vm.arg(c, 0);
                Ok(Value::Bool(matches!(vm.to_integer(&n)?, 1.0 | 2.0 | 4.0 | 8.0)))
            }),
            ("load", 2, |vm, c| {
                let (v, i) = place(vm, c, Needs::Whole)?;
                let v = again(vm, v, i)?;
                Ok(vm.exchange(v, i, |_| None))
            }),
            ("notify", 3, notify),
            ("or", 3, |vm, c| change(vm, c, |a, b| a | b)),
            ("pause", 0, |vm, c| {
                let n = vm.arg(c, 0);
                if !matches!(n, Value::Undefined) && !matches!(n, Value::Num(n) if n.fract() == 0.0) {
                    return Err(vm.type_error("Atomics.pause needs a whole number"));
                }
                std::hint::spin_loop();
                Ok(Value::Undefined)
            }),
            ("store", 3, store),
            ("sub", 3, |vm, c| change(vm, c, |a, b| a.wrapping_sub(b))),
            ("wait", 4, |vm, c| wait(vm, c, false)),
            ("waitAsync", 4, |vm, c| wait(vm, c, true)),
            ("xor", 3, |vm, c| change(vm, c, |a, b| a ^ b)),
        ],
    );
    vm.set_global_value("Atomics", Value::Obj(o));
}

/// An argument as a length or place: a whole number from 0 on.
pub fn index(vm: &mut Vm, v: &Value) -> Res<usize> {
    let n = vm.to_integer(v)?;
    if !(0.0..=9_007_199_254_740_991.0).contains(&n) {
        return Err(vm.range_error("Invalid index or length"));
    }
    Ok(n as usize)
}

// ---- Buffers ----

fn this_buffer(vm: &mut Vm, c: Call, shared: bool) -> Res<Obj> {
    if let Value::Obj(o) = vm.this(c)
        && match vm.heap.kind(o) {
            Kind::Buffer(_) => !shared,
            Kind::Shared(_) => shared,
            _ => false,
        }
    {
        return Ok(o);
    }
    Err(vm.wrong_this(if shared { "Method of SharedArrayBuffer" } else { "Method of ArrayBuffer" }))
}

fn check_size(vm: &mut Vm, n: usize) -> Res<()> {
    if n > MAX_BYTES { Err(vm.range_error("Array buffer allocation failed")) } else { Ok(()) }
}

pub fn allocate(vm: &mut Vm, n: usize) -> Res<Obj> {
    check_size(vm, n)?;
    Ok(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(vec![0; n].into())))
}

fn new_buffer(vm: &mut Vm, c: Call, shared: bool) -> Res {
    vm.needs_new(c, if shared { "SharedArrayBuffer" } else { "ArrayBuffer" })?;
    let (n, options) = (vm.arg(c, 0), vm.arg(c, 1));
    let n = index(vm, &n)?;
    let mut max = None;
    if let Value::Obj(o) = options {
        let key = vm.heap.key("maxByteLength");
        let v = vm.get(o, key)?;
        if !v.is_undefined() {
            max = Some(index(vm, &v)?);
        }
    }
    if max.is_some_and(|m| n > m) {
        return Err(vm.range_error("Invalid array buffer max length"));
    }
    let default = if shared { Proto::SharedArrayBuffer } else { Proto::ArrayBuffer };
    let o = vm.new_for(c, default, Kind::Ordinary)?;
    check_size(vm, max.unwrap_or(n))?;
    if shared {
        *vm.heap.kind_mut(o) = Kind::Shared(Shared::new(n, max));
    } else {
        *vm.heap.kind_mut(o) = Kind::Buffer(vec![0; n].into());
        if let Some(m) = max {
            vm.set_buffer_max(o, m);
        }
    }
    vm.heap.debt += max.unwrap_or(n);
    Ok(Value::Obj(o))
}

fn detached(vm: &mut Vm) -> Value {
    vm.type_error("Cannot perform this on a detached ArrayBuffer")
}

fn slice(vm: &mut Vm, c: Call, shared: bool) -> Res {
    let o = this_buffer(vm, c, shared)?;
    let Some(n) = vm.buffer_len(o) else { return Err(detached(vm)) };
    let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
    let a = vm.to_position(&a, n, 0)?;
    let b = vm.to_position(&b, n, n)?.max(a);
    let default = if shared { Proto::SharedArrayBuffer } else { Proto::ArrayBuffer };
    let Some(species) = vm.species(o, default)? else {
        // The length may have changed on the way.
        let Some(n) = vm.buffer_len(o) else { return Err(detached(vm)) };
        let mut bytes = vm.copy_out(o, a.min(n), b.min(n));
        bytes.resize(b - a, 0);
        let kind = if shared { Kind::Shared(Shared::new(b - a, None)) } else { Kind::Buffer(vec![0; b - a].into()) };
        let new = vm.new_object(default, kind);
        vm.copy_in(new, 0, &bytes);
        return Ok(Value::Obj(new));
    };
    let new = vm.construct(&species, &[Value::from(b - a)], None)?;
    let fits = |vm: &Vm, x: Obj| match vm.heap.kind(x) {
        Kind::Buffer(_) => !shared,
        Kind::Shared(_) => shared,
        _ => false,
    };
    let Some(x) = new.as_obj().filter(|x| fits(vm, *x)) else {
        return Err(vm.type_error("Symbol.species has made something else"));
    };
    let same = match (vm.heap.kind(x), vm.heap.kind(o)) {
        (Kind::Shared(a), Kind::Shared(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => x == o,
    };
    let have = match vm.buffer_len(x) {
        Some(have) if !same => have,
        _ => return Err(vm.type_error("Symbol.species has made a buffer that cannot be used")),
    };
    if have < b - a {
        return Err(vm.type_error("Symbol.species has made a buffer that is too short"));
    }
    let Some(n) = vm.buffer_len(o) else { return Err(detached(vm)) };
    let bytes = vm.copy_out(o, a.min(n), b.min(n));
    vm.copy_in(x, 0, &bytes);
    Ok(new)
}

fn resize(vm: &mut Vm, c: Call) -> Res {
    let o = this_buffer(vm, c, false)?;
    let max = vm.buffer_max(o);
    if !vm.is_resizable(o) {
        return Err(vm.type_error("the buffer cannot be resized"));
    }
    let n = vm.arg(c, 0);
    let n = index(vm, &n)?;
    let Some(max) = max.filter(|_| vm.buffer_len(o).is_some()) else { return Err(detached(vm)) };
    if n > max {
        return Err(vm.range_error("Invalid length for resizing"));
    }
    vm.resize(o, n);
    vm.heap.debt += n;
    Ok(Value::Undefined)
}

fn grow(vm: &mut Vm, c: Call) -> Res {
    let o = this_buffer(vm, c, true)?;
    if vm.buffer_max(o).is_none() {
        return Err(vm.type_error("the buffer cannot grow"));
    }
    let n = vm.arg(c, 0);
    let n = index(vm, &n)?;
    if !vm.resize(o, n) {
        return Err(vm.range_error("Invalid length for growing"));
    }
    Ok(Value::Undefined)
}

fn transfer(vm: &mut Vm, c: Call, keeps: bool) -> Res {
    let o = this_buffer(vm, c, false)?;
    let n = vm.arg(c, 0);
    let n = if n.is_undefined() { vm.buffer_len(o).unwrap_or(0) } else { index(vm, &n)? };
    if vm.buffer_len(o).is_none() {
        return Err(detached(vm));
    }
    let max = vm.buffer_max(o).filter(|_| keeps);
    if max.is_some_and(|m| n > m) {
        return Err(vm.range_error("Invalid array buffer length"));
    }
    if vm.is_fixed_buffer(o) {
        return Err(vm.type_error("The memory of a WebAssembly module cannot be transferred"));
    }
    check_size(vm, n)?;
    let mut b = vm.detach(o);
    b.resize(n, 0);
    let new = vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.into()));
    if let Some(m) = max {
        vm.set_buffer_max(new, m);
    }
    Ok(Value::Obj(new))
}

// ---- DataView ----

fn new_view(vm: &mut Vm, c: Call) -> Res {
    vm.needs_new(c, "DataView")?;
    let (Value::Obj(buffer), offset, length) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2)) else {
        return Err(vm.type_error("First argument to DataView constructor must be an ArrayBuffer"));
    };
    if !matches!(vm.heap.kind(buffer), Kind::Buffer(_) | Kind::Shared(_)) {
        return Err(vm.type_error("First argument to DataView constructor must be an ArrayBuffer"));
    }
    let offset = index(vm, &offset)?;
    let Some(total) = vm.buffer_len(buffer) else { return Err(detached(vm)) };
    let outside = |vm: &mut Vm| vm.range_error("Start offset is outside the bounds of the buffer");
    if offset > total {
        return Err(outside(vm));
    }
    let tracks = length.is_undefined() && vm.buffer_max(buffer).is_some();
    let length = if length.is_undefined() { total - offset } else { index(vm, &length)? };
    if offset.saturating_add(length) > total {
        return Err(outside(vm));
    }
    let o = vm.new_for(c, Proto::DataView, Kind::Ordinary)?;
    // Finding the prototype may have changed the buffer.
    let Some(total) = vm.buffer_len(buffer) else { return Err(detached(vm)) };
    if offset > total || !tracks && offset + length > total {
        return Err(outside(vm));
    }
    let t = vm.new_view(buffer, Element::U8, offset, (!tracks).then_some(length));
    *vm.heap.kind_mut(o) = Kind::DataView(t);
    Ok(Value::Obj(o))
}

fn this_view(vm: &mut Vm, c: Call) -> Res<(Obj, Obj)> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::DataView(t) = vm.heap.kind(o)
    {
        return Ok((t.buffer, o));
    }
    Err(vm.wrong_this("Method of DataView"))
}

fn view_size(vm: &mut Vm, c: Call, f: fn(View) -> usize) -> Res {
    let (_, o) = this_view(vm, c)?;
    Ok(Value::from(vm.view(o).map_or(0, f)))
}

fn living_view(vm: &mut Vm, c: Call) -> Res<View> {
    let (_, o) = this_view(vm, c)?;
    vm.view(o).ok_or_else(|| vm.type_error("the buffer of the DataView is detached or too short"))
}

fn view_place(vm: &mut Vm, c: Call, e: Element, i: usize) -> Res<(Obj, usize)> {
    let v = living_view(vm, c)?;
    if i.saturating_add(e.size()) > v.len {
        return Err(vm.range_error("Offset is outside the bounds of the DataView"));
    }
    Ok((v.buffer, v.offset + i))
}

fn view_get(vm: &mut Vm, c: Call, e: Element) -> Res {
    this_view(vm, c)?;
    let i = vm.arg(c, 0);
    let i = index(vm, &i)?;
    let little = vm.arg(c, 1).truthy();
    let (b, at) = view_place(vm, c, e, i)?;
    Ok(vm.load(b, at, e, little).unwrap_or_default())
}

fn view_set(vm: &mut Vm, c: Call, e: Element) -> Res {
    this_view(vm, c)?;
    let i = vm.arg(c, 0);
    let i = index(vm, &i)?;
    let (v, little) = (vm.arg(c, 1), vm.arg(c, 2).truthy());
    let v = if e.is_big() { Value::BigInt(vm.to_bigint(&v)?) } else { Value::Num(vm.to_number(&v)?) };
    let (b, at) = view_place(vm, c, e, i)?;
    vm.store(b, at, e, &v, little);
    Ok(Value::Undefined)
}

// ---- Atomics ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Needs {
    /// Any array of whole numbers.
    Whole,
    /// One of those that `notify` knows.
    Waitable,
    /// One that somebody else can change.
    Shared,
}

/// The view and the place in it that an operation of `Atomics` is about.
fn place(vm: &mut Vm, c: Call, needs: Needs) -> Res<(View, usize)> {
    let v = match vm.arg(c, 0) {
        Value::Obj(o) if matches!(vm.heap.kind(o), Kind::Typed(_)) => vm.view(o),
        _ => return Err(vm.type_error("Atomics needs a typed array")),
    };
    let Some(v) = v else { return Err(detached(vm)) };
    let fits = match v.e {
        Element::I32 | Element::I64 => true,
        Element::U8Clamped | Element::F16 | Element::F32 | Element::F64 => false,
        _ => needs == Needs::Whole,
    };
    if !fits {
        return Err(vm.type_error("Atomics cannot use this type of array"));
    }
    if needs == Needs::Shared && !matches!(vm.heap.kind(v.buffer), Kind::Shared(_)) {
        return Err(vm.type_error("Atomics.wait needs shared memory"));
    }
    let i = vm.arg(c, 1);
    let i = index(vm, &i)?;
    if i >= v.len {
        return Err(vm.range_error("Invalid atomic access index"));
    }
    Ok((v, i))
}

/// Looks at the array again, after a conversion that may have changed it.
fn again(vm: &mut Vm, v: View, i: usize) -> Res<View> {
    match vm.view(v.o) {
        None => Err(detached(vm)),
        Some(v) if i >= v.len => Err(vm.range_error("Invalid atomic access index")),
        Some(v) => Ok(v),
    }
}

fn operand(vm: &mut Vm, e: Element, v: &Value) -> Res {
    Ok(if e.is_big() { Value::BigInt(vm.to_bigint(v)?) } else { Value::Num(vm.to_integer(v)?) })
}

fn change(vm: &mut Vm, c: Call, f: fn(u64, u64) -> u64) -> Res {
    let (v, i) = place(vm, c, Needs::Whole)?;
    let x = vm.arg(c, 2);
    let x = operand(vm, v.e, &x)?;
    let v = again(vm, v, i)?;
    let x = Vm::bits_of(v.e, &x);
    Ok(vm.exchange(v, i, |old| Some(f(old, x))))
}

fn store(vm: &mut Vm, c: Call) -> Res {
    let (v, i) = place(vm, c, Needs::Whole)?;
    let x = vm.arg(c, 2);
    let x = operand(vm, v.e, &x)?;
    let v = again(vm, v, i)?;
    let bits = Vm::bits_of(v.e, &x);
    vm.exchange(v, i, |_| Some(bits));
    // There is no negative zero among whole numbers.
    Ok(if let Value::Num(n) = x { Value::Num(n + 0.0) } else { x })
}

fn compare_exchange(vm: &mut Vm, c: Call) -> Res {
    let (v, i) = place(vm, c, Needs::Whole)?;
    let (want, x) = (vm.arg(c, 2), vm.arg(c, 3));
    let want = operand(vm, v.e, &want)?;
    let x = operand(vm, v.e, &x)?;
    let v = again(vm, v, i)?;
    let mask = if v.e.size() == 8 { u64::MAX } else { (1 << (8 * v.e.size())) - 1 };
    let (want, x) = (Vm::bits_of(v.e, &want) & mask, Vm::bits_of(v.e, &x));
    Ok(vm.exchange(v, i, |old| (old == want).then_some(x)))
}

fn notify(vm: &mut Vm, c: Call) -> Res {
    // Other memory is fine as well, only nobody waits for it.
    let (v, i) = place(vm, c, Needs::Waitable)?;
    let n = vm.arg(c, 2);
    let n = if n.is_undefined() { f64::INFINITY } else { vm.to_integer(&n)?.max(0.0) };
    let Kind::Shared(s) = vm.heap.kind(v.buffer) else { return Ok(Value::Num(0.0)) };
    Ok(Value::from(s.notify(v.offset + i * v.e.size(), n)))
}

fn wait(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    let (v, i) = place(vm, c, Needs::Shared)?;
    let (want, ms) = (vm.arg(c, 2), vm.arg(c, 3));
    let want = if v.e.is_big() {
        Value::BigInt(vm.to_bigint(&want)?)
    } else {
        Value::Num(f64::from(crate::convert::to_int32(vm.to_number(&want)?)))
    };
    let ms = vm.to_number(&ms)?;
    let ms = if ms.is_nan() { f64::INFINITY } else { ms.max(0.0) };
    if !is_async {
        if !vm.may_block {
            return Err(vm.type_error("Atomics.wait cannot be called here"));
        }
        return Ok(Value::str(vm.wait(v, i, &want, ms, None)));
    }
    let p = vm.new_promise();
    let r = vm.wait(v, i, &want, ms, Some(p));
    let out = vm.plain_object();
    let (waits, value) = if r.is_empty() { (true, Value::Obj(p)) } else { (false, Value::str(r)) };
    let key = vm.heap.key("async");
    vm.set(out, key, Value::Bool(waits))?;
    vm.set(out, k::VALUE, value)?;
    Ok(Value::Obj(out))
}
