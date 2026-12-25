//! Iterators, generators and the methods all iterators share.

use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::Value;
use crate::vm::{Call, Stop, Vm};

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Iterator);
    vm.constructor(
        "Iterator",
        0,
        |vm, c| {
            vm.needs_new(c, "Iterator")?;
            vm.new_for(c, Proto::Iterator, Kind::Ordinary).map(Value::Obj)
        },
        Proto::Iterator,
    );
    vm.method_at(p, k::ITERATOR, "[Symbol.iterator]", 0, super::return_this);
    vm.methods(
        p,
        &[
            ("toArray", 0, to_array),
            ("forEach", 1, for_each),
            ("some", 1, some),
            ("every", 1, every),
            ("find", 1, find),
            ("reduce", 1, reduce),
            ("map", 1, |vm, c| helper(vm, c, "map")),
            ("filter", 1, |vm, c| helper(vm, c, "filter")),
            ("take", 1, |vm, c| helper(vm, c, "take")),
            ("drop", 1, |vm, c| helper(vm, c, "drop")),
            ("flatMap", 1, |vm, c| helper(vm, c, "flatMap")),
        ],
    );
    let p = vm.proto(Proto::AsyncIterator);
    vm.method_at(p, k::ASYNC_ITERATOR, "[Symbol.asyncIterator]", 0, super::return_this);

    for (p, name) in [
        (Proto::ArrayIterator, "Array Iterator"),
        (Proto::MapIterator, "Map Iterator"),
        (Proto::SetIterator, "Set Iterator"),
        (Proto::StringIterator, "String Iterator"),
    ] {
        let array = p == Proto::ArrayIterator;
        let p = vm.proto(p);
        let f = vm.method(p, "next", 0, next);
        vm.known.insert(f, crate::jit::Known::IterNext);
        if array {
            vm.array_next = Some(f);
        }
        vm.tag(p, name);
    }

    let p = vm.proto(Proto::Generator);
    vm.methods(
        p,
        &[
            ("next", 1, |vm, c| generator(vm, c, 0)),
            ("return", 1, |vm, c| generator(vm, c, 2)),
            ("throw", 1, |vm, c| generator(vm, c, 1)),
        ],
    );
    vm.knows(p, "next", crate::jit::Known::GeneratorNext);
    vm.tag(p, "Generator");
    let functions = vm.proto(Proto::GeneratorFunction);
    link(vm, functions, p);

    let p = vm.proto(Proto::AsyncGenerator);
    vm.methods(
        p,
        &[
            ("next", 1, |vm, c| async_generator(vm, c, 0)),
            ("return", 1, |vm, c| async_generator(vm, c, 2)),
            ("throw", 1, |vm, c| async_generator(vm, c, 1)),
        ],
    );
    vm.tag(p, "AsyncGenerator");
    let functions = vm.proto(Proto::AsyncGeneratorFunction);
    link(vm, functions, p);
}

fn link(vm: &mut Vm, functions: crate::value::Obj, p: crate::value::Obj) {
    use crate::heap::Flags;
    vm.heap.put(functions, k::PROTOTYPE, Value::Obj(p), Flags::CONFIGURABLE);
    vm.heap.put(p, k::CONSTRUCTOR, Value::Obj(functions), Flags::CONFIGURABLE);
}

fn next(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(i) = vm.this(c) else { return Err(vm.wrong_this("next")) };
    Ok(match vm.iter_next(i)? {
        Some(v) => vm.step_object(v, false),
        None => vm.step_object(Value::Undefined, true),
    })
}

fn generator(vm: &mut Vm, c: Call, mode: i32) -> Res {
    let (this, v) = (vm.this(c), vm.arg(c, 0));
    let state = match &this {
        Value::Obj(o) => match vm.heap.kind(*o) {
            Kind::Generator(g) => Some((*o, g.state)),
            _ => None,
        },
        _ => None,
    };
    let Some((g, state)) = state else { return Err(vm.wrong_this("Method of generator")) };
    match (state, mode) {
        (GeneratorState::Running, _) => return Err(vm.type_error("Generator is already running")),
        (GeneratorState::Done, 0) => return Ok(vm.step_object(Value::Undefined, true)),
        (GeneratorState::Done | GeneratorState::Start, 1 | 2) => {
            if let Kind::Generator(g) = vm.heap.kind_mut(g) {
                g.state = GeneratorState::Done;
                g.frame = None;
            }
            return if mode == 1 { Err(v) } else { Ok(vm.step_object(v, true)) };
        }
        _ => {}
    }
    let v = vm.resume(g, mode, v)?;
    if vm.stopped == Stop::Result {
        return Ok(v);
    }
    let done = vm.stopped != Stop::Yield;
    Ok(vm.step_object(v, done))
}

fn async_generator(vm: &mut Vm, c: Call, mode: i32) -> Res {
    let (this, v) = (vm.this(c), vm.arg(c, 0));
    vm.async_generator_request(this, mode, v)
}

// ---- Helpers of all iterators ----

fn each(vm: &mut Vm, c: Call, mut f: impl FnMut(&mut Vm, Value, usize) -> Res<bool>) -> Res<()> {
    let i = vm.this(c);
    if !matches!(i, Value::Obj(_)) {
        return Err(vm.wrong_this("Method of Iterator"));
    }
    let next = vm.get_v(&i, k::NEXT)?;
    let mut n = 0;
    while let Some(v) = vm.iterator_step(&i, &next)? {
        match f(vm, v, n) {
            Ok(true) => n += 1,
            Ok(false) => return vm.close_iterator(&i),
            Err(e) => {
                let _ = vm.close_iterator(&i);
                return Err(e);
            }
        }
    }
    Ok(())
}

fn to_array(vm: &mut Vm, c: Call) -> Res {
    let a = vm.new_array(Vec::new());
    each(vm, c, |vm, v, _| {
        if let Kind::Array(items) = vm.heap.kind_mut(a) {
            items.push(v);
        }
        Ok(true)
    })?;
    Ok(Value::Obj(a))
}

fn for_each(vm: &mut Vm, c: Call) -> Res {
    let f = vm.callback(c, 0)?;
    each(vm, c, |vm, v, i| vm.call(&f, Value::Undefined, &[v, Value::from(i)]).map(|_| true))?;
    Ok(Value::Undefined)
}

fn some(vm: &mut Vm, c: Call) -> Res {
    let f = vm.callback(c, 0)?;
    let mut hit = false;
    each(vm, c, |vm, v, i| {
        hit = vm.call(&f, Value::Undefined, &[v, Value::from(i)])?.truthy();
        Ok(!hit)
    })?;
    Ok(Value::Bool(hit))
}

fn every(vm: &mut Vm, c: Call) -> Res {
    let f = vm.callback(c, 0)?;
    let mut all = true;
    each(vm, c, |vm, v, i| {
        all = vm.call(&f, Value::Undefined, &[v, Value::from(i)])?.truthy();
        Ok(all)
    })?;
    Ok(Value::Bool(all))
}

fn find(vm: &mut Vm, c: Call) -> Res {
    let f = vm.callback(c, 0)?;
    let mut found = Value::Undefined;
    each(vm, c, |vm, v, i| {
        if vm.call(&f, Value::Undefined, &[v.clone(), Value::from(i)])?.truthy() {
            found = v;
            return Ok(false);
        }
        Ok(true)
    })?;
    Ok(found)
}

fn reduce(vm: &mut Vm, c: Call) -> Res {
    let f = vm.callback(c, 0)?;
    let mut total = (c.argc > 1).then(|| vm.arg(c, 1));
    each(vm, c, |vm, v, i| {
        total = Some(match total.take() {
            Some(t) => vm.call(&f, Value::Undefined, &[t, v, Value::from(i)])?,
            None => v,
        });
        Ok(true)
    })?;
    total.ok_or_else(|| vm.type_error("Reduce of a done iterator with no initial value"))
}

/// Lazy ones are easiest to write as generators.
const LAZY: &str = "({
    map: function* map(i, f) { let n = 0; for (const v of i) yield f(v, n++) },
    filter: function* filter(i, f) { let n = 0; for (const v of i) if (f(v, n++)) yield v },
    take: function* take(i, m) { if (m > 0) for (const v of i) { yield v; if (--m <= 0) break } },
    drop: function* drop(i, m) { for (const v of i) if (m > 0) m--; else yield v },
    flatMap: function* flatMap(i, f) { let n = 0; for (const v of i) yield* f(v, n++) },
})";

fn helper(vm: &mut Vm, c: Call, name: &str) -> Res {
    let (this, f) = (vm.this(c), vm.arg(c, 0));
    if matches!(name, "take" | "drop") {
        let n = vm.to_number(&f)?;
        if n.is_nan() || n < 0.0 {
            return Err(vm.range_error("must be positive"));
        }
    } else {
        vm.callback(c, 0)?;
    }
    let source = crate::code::Source::new("iterator helpers", LAZY);
    let code = vm.compile(&source, false)?;
    let all = vm.run_code(&code)?;
    let key = vm.heap.key(name);
    let make = vm.get_v(&all, key)?;
    vm.call(&make, Value::Undefined, &[this, f])
}
