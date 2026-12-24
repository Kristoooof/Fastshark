//! What machine code asks the rest of the engine for.

use super::build::{ERROR, GO_ON};
use crate::code::Op;
use crate::convert::to_int32;
use crate::value::Value;
use crate::vm::{Vm, number_math};
use cranelift_codegen::ir::Type;
use cranelift_codegen::ir::types::{F64, I64};
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Helper {
    Retain,
    Release,
    Truthy,
    Same,
    Wrap,
    Rem,
    Pow,
    /// One instruction of the interpreter.
    Step,
    Call,
    New,
    /// The rest of a call that machine code began itself.
    Finish,
}

impl Helper {
    pub fn signature(self) -> (&'static [Type], Option<Type>) {
        match self {
            Helper::Retain | Helper::Release => (&[I64, I64], None),
            Helper::Truthy => (&[I64, I64], Some(I64)),
            Helper::Same => (&[I64, I64, I64, I64], Some(I64)),
            Helper::Wrap => (&[F64], Some(I64)),
            Helper::Rem | Helper::Pow => (&[F64, F64], Some(F64)),
            Helper::Step | Helper::Call | Helper::New | Helper::Finish => (&[I64, I64, I64], Some(I64)),
        }
    }

    pub fn address(self) -> usize {
        match self {
            Helper::Retain => retain as *const () as usize,
            Helper::Release => release as *const () as usize,
            Helper::Truthy => truthy as *const () as usize,
            Helper::Same => same as *const () as usize,
            Helper::Wrap => wrap as *const () as usize,
            Helper::Rem => rem as *const () as usize,
            Helper::Pow => pow as *const () as usize,
            Helper::Step => step as *const () as usize,
            Helper::Call => call as *const () as usize,
            Helper::New => new as *const () as usize,
            Helper::Finish => finish as *const () as usize,
        }
    }
}

/// The value made of two words, without owning it.
fn borrow(a: u64, b: u64) -> ManuallyDrop<Value> {
    // SAFETY: machine code only passes on words that it has read from a value
    // that is still alive, or that it has made with the same layout.
    unsafe { std::mem::transmute::<[u64; 2], ManuallyDrop<Value>>([a, b]) }
}

extern "C" fn retain(a: u64, b: u64) {
    std::mem::forget(Value::clone(&borrow(a, b)));
}

extern "C" fn release(a: u64, b: u64) {
    drop(ManuallyDrop::into_inner(borrow(a, b)));
}

extern "C" fn truthy(a: u64, b: u64) -> i64 {
    borrow(a, b).truthy().into()
}

extern "C" fn same(a: u64, b: u64, c: u64, d: u64) -> i64 {
    borrow(a, b).strict_eq(&borrow(c, d)).into()
}

extern "C" fn wrap(n: f64) -> i64 {
    to_int32(n).into()
}

extern "C" fn rem(a: f64, b: f64) -> f64 {
    number_math(Op::Rem, a, b)
}

extern "C" fn pow(a: f64, b: f64) -> f64 {
    number_math(Op::Exp, a, b)
}

/// Runs `f`. A bug in there must not go through machine code.
fn guarded(vm: *mut Vm, f: impl FnOnce(&mut Vm) -> Result<bool, Value>) -> i64 {
    // SAFETY: the machine code got it from `Vm::run_machine`, which does not
    // touch it in the meantime.
    let vm = unsafe { &mut *vm };
    match catch_unwind(AssertUnwindSafe(|| f(vm))) {
        Ok(Ok(true)) => 0,
        Ok(Ok(false)) => GO_ON,
        Ok(Err(e)) => {
            vm.machine_error = Some(e);
            ERROR
        }
        Err(_) => {
            vm.terminated = true;
            vm.machine_error = Some(Value::str("internal error"));
            ERROR
        }
    }
}

extern "C" fn step(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.one_step(pc).map(|()| true))
}

extern "C" fn call(vm: *mut Vm, pc: usize, argc: usize) -> i64 {
    guarded(vm, |vm| vm.machine_call(pc, argc, false))
}

extern "C" fn new(vm: *mut Vm, pc: usize, argc: usize) -> i64 {
    guarded(vm, |vm| vm.machine_call(pc, argc, true))
}

extern "C" fn finish(vm: *mut Vm, _: usize, code: i64) -> i64 {
    guarded(vm, |vm| vm.finish_call(code))
}

/// How many values an instruction takes from the stack, and how many it leaves
/// there. Only for those that go on with the next instruction.
pub fn effect(op: Op) -> Option<(usize, usize)> {
    use Op::*;
    Some(match op {
        Special(_) | GetGlobal(_) | GetGlobalOrUndefined(_) | NewPrivate(_) | NewObject | Template(_) | Regex(_)
        | Closure(_) | ImportMeta => (0, 1),
        SetGlobal(_) | InitGlobal(_) => (1, 0),
        GetIndexMethod | NameFunction(_) => (2, 2),
        Delete | In | Instanceof | GetPrivate | HasPrivate | Append | AppendAll | DefineProp(_) | SetProto
        | CopyProps | InitFields | Eq | Ne => (2, 1),
        GetSuper | SetPrivate | AddPrivate | AddPrivateMethod(_) | DefineIndex | DefineMethod(..) | IterCloseUnder
        | IterCloseQuiet => (3, 1),
        SetSuper => (4, 1),
        NewArray(n) | Concat(n) => (n as usize, 1),
        AppendHole | CopyRest | RequireObject | ToKey | Typeof | ForInStart | Import => (1, 1),
        SuperCall(n) => (n as usize + 2, 1),
        SuperCallSpread => (3, 1),
        Class(..) | GetIterator | GetAsyncIterator | WithFind(_) => (1, 2),
        SetFields => (3, 2),
        IterStep | IterRest | IterCall | AsyncIterClose => (2, 3),
        IterClose => (2, 0),
        _ => return None,
    })
}
