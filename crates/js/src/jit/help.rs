//! What machine code asks the rest of the engine for.

use super::build::{ERROR, GO_ON};
use crate::code::Choice;
use crate::code::Op;
use crate::convert::to_int32;
use crate::heap::NO_SHAPE;
use crate::object::Kind;
use crate::realm::Proto;
use crate::value::{Key, Obj, Value};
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
    Choose,
    Same,
    Wrap,
    Rem,
    Pow,
    /// One instruction of the interpreter.
    Step,
    /// The same where the machine code expected something else.
    Miss,
    Getter,
    Call,
    New,
    /// A function from a number to a number.
    Apply,
    TextLen,
    /// A character, or -1.
    CharCode,
    /// Adds to a list; the new length or -1.
    Push,
    /// Adds a property, where the shape afterwards is known. Whether it did.
    AddSlot,
    NewObject,
    NewCell,
    Closure,
    /// The address of an entry of a dictionary, or 0.
    Entry,
    /// The object for a constructor.
    MakeThis,
    Prologue,
    /// `+` of the two on top.
    Add,
    /// Adds the top to a variable.
    AddTo,
    Spread,
    NewSpread,
    NewArray,
    Iterate,
    IterStep,
    IterClose,
    AppendAll,
    /// The rest of a call that machine code began itself.
    Finish,
    /// The result of the constructor of a derived class.
    ReturnThis,
    MakeObject,
    TakeItems,
    /// Whether nobody has changed how lists are looped over.
    Plain,
    /// Where the value of a property is, by its key, or null.
    Place,
    /// The short way of a built-in getter. Whether it gave something that
    /// needs no counting; that is in `Vm::result`.
    Quick,
    /// Whether a built-in function may work with its `this`.
    Own,
    /// Something old has been changed.
    Changed,
}

impl Helper {
    pub fn signature(self) -> (&'static [Type], Option<Type>) {
        match self {
            Helper::Retain | Helper::Release => (&[I64, I64], None),
            Helper::Truthy => (&[I64, I64], Some(I64)),
            Helper::Choose => (&[I64, I64, I64], Some(I64)),
            Helper::Same => (&[I64, I64, I64, I64], Some(I64)),
            Helper::Wrap => (&[F64], Some(I64)),
            Helper::Apply => (&[I64, F64], Some(F64)),
            Helper::TextLen => (&[I64, I64], Some(I64)),
            Helper::CharCode => (&[I64, I64, I64], Some(I64)),
            Helper::Push => (&[I64, I64, I64, I64], Some(I64)),
            Helper::AddSlot => (&[I64, I64, I64, I64, I64], Some(I64)),
            Helper::NewObject => (&[I64, I64], Some(I64)),
            Helper::NewCell => (&[I64, I64, I64], Some(I64)),
            Helper::Entry => (&[I64, I64, I64, I64], Some(I64)),
            Helper::Plain => (&[I64], Some(I64)),
            Helper::Changed => (&[I64, I64], None),
            Helper::Place | Helper::Quick => (&[I64, I64, I64], Some(I64)),
            Helper::Closure | Helper::MakeThis => (&[I64, I64], Some(I64)),
            Helper::Rem | Helper::Pow => (&[F64, F64], Some(F64)),
            Helper::Step
            | Helper::Miss
            | Helper::Getter
            | Helper::Call
            | Helper::New
            | Helper::Finish
            | Helper::ReturnThis
            | Helper::MakeObject
            | Helper::TakeItems
            | Helper::Prologue
            | Helper::Own
            | Helper::Add
            | Helper::AddTo
            | Helper::Spread
            | Helper::NewArray
            | Helper::Iterate
            | Helper::IterStep
            | Helper::IterClose
            | Helper::AppendAll
            | Helper::NewSpread => (&[I64, I64, I64], Some(I64)),
        }
    }

    pub fn address(self) -> usize {
        match self {
            Helper::Retain => retain as *const () as usize,
            Helper::Release => release as *const () as usize,
            Helper::Truthy => truthy as *const () as usize,
            Helper::Choose => choose as *const () as usize,
            Helper::Same => same as *const () as usize,
            Helper::Wrap => wrap as *const () as usize,
            Helper::Rem => rem as *const () as usize,
            Helper::Pow => pow as *const () as usize,
            Helper::Step => step as *const () as usize,
            Helper::Miss => miss as *const () as usize,
            Helper::Getter => getter as *const () as usize,
            Helper::Call => call as *const () as usize,
            Helper::Apply => apply as *const () as usize,
            Helper::TextLen => text_len as *const () as usize,
            Helper::CharCode => char_code as *const () as usize,
            Helper::Push => push as *const () as usize,
            Helper::AddSlot => add_slot as *const () as usize,
            Helper::NewObject => new_object as *const () as usize,
            Helper::NewCell => new_cell as *const () as usize,
            Helper::Entry => entry as *const () as usize,
            Helper::Closure => closure as *const () as usize,
            Helper::MakeThis => make_this as *const () as usize,
            Helper::Prologue => prologue as *const () as usize,
            Helper::Own => own as *const () as usize,
            Helper::Add => add as *const () as usize,
            Helper::AddTo => add_to as *const () as usize,
            Helper::Spread => spread as *const () as usize,
            Helper::NewArray => new_array as *const () as usize,
            Helper::Iterate => iterate as *const () as usize,
            Helper::IterStep => iter_step as *const () as usize,
            Helper::IterClose => iter_close as *const () as usize,
            Helper::AppendAll => append_all as *const () as usize,
            Helper::NewSpread => new_spread as *const () as usize,
            Helper::New => new as *const () as usize,
            Helper::Finish => finish as *const () as usize,
            Helper::ReturnThis => return_this as *const () as usize,
            Helper::MakeObject => make_object as *const () as usize,
            Helper::TakeItems => take_items as *const () as usize,
            Helper::Plain => plain as *const () as usize,
            Helper::Changed => changed as *const () as usize,
            Helper::Place => place as *const () as usize,
            Helper::Quick => quick as *const () as usize,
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

/// SAFETY: machine code hands over what lives as long as itself.
extern "C" fn choose(choice: *const Choice, a: u64, b: u64) -> i64 {
    unsafe { &*choice }.find(&borrow(a, b)).into()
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

extern "C" fn apply(f: usize, n: f64) -> f64 {
    // SAFETY: the address of such a function, from `Known::Of`.
    let f = unsafe { std::mem::transmute::<usize, fn(f64) -> f64>(f) };
    f(n)
}

extern "C" fn text_len(a: u64, b: u64) -> i64 {
    if let Value::Str(s) = &*borrow(a, b) { s.len() as i64 } else { 0 }
}

extern "C" fn char_code(a: u64, b: u64, i: i64) -> i64 {
    match &*borrow(a, b) {
        Value::Str(s) if (0..s.len() as i64).contains(&i) => i64::from(s.unit(i as usize)),
        _ => -1,
    }
}

extern "C" fn push(vm: *mut Vm, o: u64, a: u64, b: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    let o = Obj(o as u32);
    let object = vm.heap.get(o);
    if object.shape == NO_SHAPE || !object.extensible || vm.indexed_protos {
        return -1;
    }
    let Kind::Array(items) = vm.heap.kind_mut(o) else { return -1 };
    items.push(Value::clone(&borrow(a, b)));
    let n = items.len() as i64;
    vm.heap.debt += size_of::<Value>();
    n
}

extern "C" fn add_slot(vm: *mut Vm, o: u64, shape: u64, a: u64, b: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    vm.heap.add_cached(Obj(o as u32), shape as u32, Value::clone(&borrow(a, b))).into()
}

extern "C" fn new_object(vm: *mut Vm, room: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    let o = vm.make_with(Proto::Object, || Kind::Ordinary);
    vm.heap.get_mut(o).slots.reserve_exact(room as usize);
    i64::from(o.0)
}

extern "C" fn new_cell(vm: *mut Vm, a: u64, b: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    i64::from(vm.heap.new_cell(Value::clone(&borrow(a, b))).0)
}

extern "C" fn entry(vm: *mut Vm, o: u64, key: u64, i: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    vm.heap.entry_at(Obj(o as u32), Key::from_number(key as u32), i as u32) as i64
}

extern "C" fn closure(vm: *mut Vm, i: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic, as the variables that
    // the function takes along are there.
    let vm = unsafe { &mut *vm };
    vm.machine_closure(i as u32).map_or(-1, |o| i64::from(o.0))
}

extern "C" fn make_this(vm: *mut Vm, f: u64) -> i64 {
    let mut o = -1;
    let r = guarded(vm, |vm| {
        o = i64::from(vm.make_this(Obj(f as u32))?.0);
        Ok(true)
    });
    if r == 0 { o } else { -1 }
}

extern "C" fn prologue(vm: *mut Vm, _: usize, _: usize) -> i64 {
    guarded(vm, |vm| {
        if let Some(l) = vm.frames.last().map(|f| f.code) {
            vm.prologue(&l.code);
        }
        Ok(true)
    })
}

extern "C" fn add(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.machine_add(pc).map(|()| true))
}

extern "C" fn add_to(vm: *mut Vm, pc: usize, slot: usize) -> i64 {
    guarded(vm, |vm| vm.machine_add_to(pc, slot).map(|()| true))
}

extern "C" fn new_array(vm: *mut Vm, _: usize, n: usize) -> i64 {
    guarded(vm, |vm| {
        let items = vm.take_top(n);
        let a = vm.make_with(Proto::Array, || Kind::Array(items));
        vm.stack.push(Value::Obj(a));
        Ok(true)
    })
}

extern "C" fn iterate(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| {
        if let Some(Value::Obj(o)) = vm.stack.last()
            && vm.is_plain_list(*o)
        {
            if let Some(f) = vm.frames.last() {
                f.code.heat.note(pc, super::seen::NUM);
            }
            vm.set_pc(pc + 1);
            vm.stack.push(Value::Num(0.0));
            return Ok(true);
        }
        vm.one_step(pc).map(|()| true)
    })
}

extern "C" fn iter_step(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| {
        let n = vm.stack.len();
        match vm.array_step(n) {
            Some(Some(v)) => {
                if let Some(f) = vm.frames.last() {
                    f.code.heat.note(pc, super::seen::of(&v));
                }
                vm.set_pc(pc + 1);
                vm.stack.push(v);
                Ok(true)
            }
            _ => vm.one_step(pc).map(|()| true),
        }
    })
}

extern "C" fn iter_close(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.machine_close(pc).map(|()| true))
}

extern "C" fn append_all(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| {
        let n = vm.stack.len();
        if let (Value::Obj(to), Value::Obj(from)) = (&vm.stack[n - 2], &vm.stack[n - 1]) {
            let (to, from) = (*to, *from);
            if let Some(items) = vm.plain_items(from)
                && let Kind::Array(list) = vm.heap.kind_mut(to)
            {
                let more = items.len() * size_of::<Value>();
                list.extend(items);
                vm.heap.debt += more;
                vm.stack.pop();
                return Ok(true);
            }
        }
        vm.one_step(pc).map(|()| true)
    })
}

extern "C" fn spread(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.machine_spread(pc, false))
}

extern "C" fn new_spread(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.machine_spread(pc, true))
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

extern "C" fn getter(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.ask_getter(pc).map(|()| true))
}

extern "C" fn miss(vm: *mut Vm, pc: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.missed(pc).map(|()| true))
}

extern "C" fn call(vm: *mut Vm, pc: usize, argc: usize) -> i64 {
    guarded(vm, |vm| vm.machine_call(pc, argc, false))
}

extern "C" fn new(vm: *mut Vm, pc: usize, argc: usize) -> i64 {
    guarded(vm, |vm| vm.machine_call(pc, argc, true))
}

extern "C" fn make_object(vm: *mut Vm, pc: usize, n: usize) -> i64 {
    guarded(vm, |vm| {
        if let Some(linked) = vm.frames.last().map(|f| f.code)
            && let Op::MakeObject(_, i) = linked.code.ops[pc]
        {
            vm.make_object(&linked, n, i);
        }
        Ok(true)
    })
}

extern "C" fn take_items(vm: *mut Vm, pc: usize, n: usize) -> i64 {
    guarded(vm, |vm| {
        vm.set_pc(pc + 1);
        if !vm.take_items(n)
            && let Some(linked) = vm.frames.last().map(|f| f.code)
            && let Op::TakeItems(_, t) = linked.code.ops[pc]
        {
            vm.set_pc(t as usize);
        }
        Ok(true)
    })
}

extern "C" fn quick(vm: *mut Vm, o: u64, f: usize) -> i64 {
    // SAFETY: as in `guarded`, and the machine code has the address of just
    // such a function.
    let (vm, f) = unsafe { (&mut *vm, std::mem::transmute::<usize, crate::object::Quick>(f)) };
    let v = catch_unwind(AssertUnwindSafe(|| f(vm, Obj(o as u32)))).unwrap_or_default();
    match v {
        None | Some(Value::Str(_) | Value::BigInt(_)) => 0,
        Some(v) => {
            // SAFETY: what was there before belongs to somebody else by now.
            unsafe { std::ptr::write(&raw mut vm.result, std::mem::ManuallyDrop::new(v)) };
            1
        }
    }
}

extern "C" fn place(vm: *mut Vm, o: u64, key: u64) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &*vm };
    vm.place_of(Obj(o as u32), Key::from_number(key as u32)) as i64
}

extern "C" fn changed(vm: *mut Vm, at: usize) {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    vm.heap.changed_at(at);
}

extern "C" fn plain(vm: *mut Vm) -> i64 {
    // SAFETY: as in `guarded`; nothing here can panic.
    let vm = unsafe { &mut *vm };
    vm.lists_are_plain().into()
}

extern "C" fn own(vm: *mut Vm, _: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.check_own().map(|()| true))
}

extern "C" fn return_this(vm: *mut Vm, _: usize, _: usize) -> i64 {
    guarded(vm, |vm| vm.return_this().map(|()| true))
}

extern "C" fn finish(vm: *mut Vm, _: usize, code: i64) -> i64 {
    guarded(vm, |vm| vm.finish_call(code))
}

/// How many values an instruction takes from the stack, and how many it leaves
/// there. Only for those that go on with the next instruction.
pub fn effect(op: Op) -> Option<(usize, usize)> {
    use Op::*;
    Some(match op {
        Special(_)
        | GetGlobal(_)
        | GetGlobalOrUndefined(_)
        | NewPrivate(_)
        | NewObject(_)
        | Template(_)
        | Regex(_)
        | Closure(_)
        | InitThis
        | ArgsLength
        | ImportMeta => (0, 1),
        SetGlobal(_) | InitGlobal(_) => (1, 0),
        ToList | ArgsItem => (1, 1),
        GetIndexMethod | NameFunction(_) | InitFields => (2, 2),
        Delete | In | Instanceof | GetPrivate | HasPrivate | Import | Append | AppendAll | DefineProp(_) | SetProto
        | CopyProps | Eq | Ne => (2, 1),
        GetSuper | SetPrivate | AddPrivate | AddPrivateMethod(_) | DefineIndex | DefineMethod(..) | IterCloseUnder
        | IterCloseQuiet => (3, 1),
        SetSuper => (4, 1),
        NewArray(n) | Concat(n) => (n as usize, 1),
        AppendHole | CopyRest | RequireObject | ToKey | Typeof | ForInStart | GetWith(_) | CheckResult
        | ThrowReference => (1, 1),
        SuperCall(n) => (n as usize + 2, 1),
        SuperCallSpread => (3, 1),
        Class(..) | GetIterator | Iterate | GetAsyncIterator | WithFind(_) => (1, 2),
        SetFields => (3, 2),
        SuperBase => (3, 3),
        BaseKey => (2, 2),
        SetHome => (3, 3),
        IterStep | IterRest | IterCall => (2, 3),
        IterClose => (2, 0),
        _ => return None,
    })
}
