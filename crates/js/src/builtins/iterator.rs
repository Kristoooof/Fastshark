//! Iterators, generators and the methods all iterators share.

use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::Value;
use crate::vm::{Call, Stop, Vm};

pub fn install(vm: &mut Vm) {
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
            Kind::Generator(g) if !g.is_async => Some((*o, g.state)),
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
