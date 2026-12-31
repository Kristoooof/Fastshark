//! The part of the interpreter that does the usual instructions.
//!
//! Every instruction is a small function that ends by jumping to the next one.
//! All that they need to know stays in registers that way: in one function
//! with a loop the compiler runs out of them, and then every instruction waits
//! for memory. Whatever is not usual is left to `Vm::execute`, with everything
//! as it was before the instruction. So nothing can fail here but built-in
//! functions, and nothing else frees objects.
//!
//! What all of this relies on, as `execute` and machine code do: the compiler
//! gives every variable a place in the frame and every jump an instruction to
//! go to, and it takes no more values from the stack than there are. Between
//! the start of the stack and `sp` are values, and nothing is written at `end`
//! or above. The stack only moves while a built-in function runs.

use crate::ast::FunctionKind;
use crate::code::{Op, Special};
use crate::convert::to_int32;
use crate::jit::{Left, seen};
use crate::object::{CodeRef, Kind, Linked, Res};
use crate::realm::Proto;
use crate::value::{CellId, Obj, Str, Value};
use crate::vm::{Frame, Vm};

/// What the instructions leave in the `Vm`.
#[derive(Default)]
pub(crate) struct Quick {
    /// Behind the last place for a value.
    end: usize,
    /// Frames of whoever called.
    stop: usize,
    /// The function in which it stopped, and its variables from outside.
    left: Option<(CodeRef, *const u32)>,
    error: Option<Value>,
    /// What the function that was called first has returned.
    result: Option<Value>,
    /// Without optimization the jumps would be calls. Then the next
    /// instruction only is noted.
    next: Option<Now>,
    /// Where `Way` leads, if that is more than it can say.
    way: Option<(Now, Handler)>,
}

/// Where the interpreter is. Taken apart it fits into registers.
#[derive(Clone, Copy)]
struct Now {
    vm: *mut Vm,
    ip: *const Op,
    sp: *mut Value,
    base: *mut Value,
    linked: *const Linked,
    upper: *const u32,
}

/// The same for whoever did the work of an instruction elsewhere. This fits
/// into two registers.
#[repr(C)]
struct Way {
    /// Null if it is another function now, or something else comes next. Then
    /// it is in `Quick::way`.
    ip: *const Op,
    sp: *mut Value,
}

/// What comes after an instruction.
enum Then {
    Next,
    /// `ip` says already where to go.
    Stay,
    /// The slow way.
    Leave,
    /// Whoever called gets the result.
    Done,
    /// Something that is seldom needed, in a function of its own.
    Go(Handler),
}
use Then::{Done, Go, Leave, Next, Stay};

/// All instructions that are done here. First those that end with a jump by
/// themselves. The compiler makes a call of it instead as soon as something on
/// the stack is lent to a function that it does not see through, and then all
/// of them return one after the other in the end, which takes longer than what
/// they do. For those, which come next, `apart` keeps the work out of the way.
/// The last ones are what is seldom needed of some.
macro_rules! instructions {
    ($abi:literal) => {
        type Handler = unsafe extern $abi fn(*mut Vm, *const Op, *mut Value, *mut Value, *const Linked, *const u32);
        handlers! {
            $abi;
            Op::Nop => nop, Op::Const(0) => constant, Op::Int(0) => int, Op::Undefined => undefined, Op::Null => null,
            Op::True => yes, Op::False => no, Op::Closure(0) => closure, Op::Prologue => prologue,
            Op::MakeObject(0, 0) => make_object, Op::Pop => pop, Op::Dup => dup, Op::Dup2 => dup2, Op::Nip => nip,
            Op::Swap => swap, Op::GetLocal(0) => get_local, Op::SetLocal(0) => set_local,
            Op::GetLocalCheck(0) => get_local_check, Op::GetLocals(0, 0) => get_locals, Op::Declare(0) => declare,
            Op::GetCell(0) => get_cell, Op::GetCellCheck(0) => get_cell_check, Op::SetCell(0) => set_cell,
            Op::GetUp(0) => get_up, Op::GetUpCheck(0) => get_up_check, Op::SetUp(0) => set_up,
            Op::GetGlobal(0) => get_global, Op::GetUpFree(0) => get_up_free, Op::UnlessLocal(0, 0) => unless_local,
            Op::KeepLocal(0) => keep_local, Op::Jump(0) => jump, Op::Loop(0) => go_round,
            Op::JumpIfFalse(0) => jump_if_false, Op::JumpIfTrue(0) => jump_if_true, Op::AndJump(0) => and_jump,
            Op::OrJump(0) => or_jump, Op::NullishJump(0) => nullish_jump, Op::JumpIfDefined(0) => jump_if_defined,
            Op::JumpIfNullish(0) => jump_if_nullish, Op::JumpIfNoFunction(0) => jump_if_no_function,
            Op::RequireObject => require_object, Op::ToKey => key_made, Op::DefineProp(0) => define_prop,
            Op::UnlessLt(0) => unless_lt, Op::UnlessLe(0) => unless_le, Op::UnlessGt(0) => unless_gt,
            Op::UnlessGe(0) => unless_ge, Op::UnlessEq(0) => unless_eq, Op::UnlessNe(0) => unless_ne,
            Op::StrictEq => strict_eq, Op::StrictNe => strict_ne, Op::Eq => loose_eq, Op::Ne => loose_ne,
            Op::Not => not, Op::Lt => lt, Op::Le => le, Op::Gt => gt, Op::Ge => ge, Op::Add => add, Op::Sub => sub,
            Op::Mul => mul, Op::Div => div, Op::Rem => rem, Op::Neg => neg, Op::BitAnd => bit_and,
            Op::BitOr => bit_or, Op::BitXor => bit_xor, Op::BitNot => bit_not, Op::Shl => shl, Op::Shr => shr,
            Op::UShr => ushr, Op::ToNumeric => numeric, Op::StepUp(0) => step_up, Op::StepDown(0) => step_down,
            Op::Step(0) => step, Op::GetProp(0) => get_prop, Op::GetLocalProp(0, 0) => get_local_prop,
            Op::GetThisProp(0) => get_this_prop, Op::GetMethod(0) => get_method, Op::GetIndex => get_index,
            Op::BaseKey => base_key, Op::GetGlobalOrUndefined(0) => get_global_or_undefined,
            Op::EndFinally(0) => end_finally, Op::Rot3 => rot3, Op::Rot4 => rot4, Op::ToNumber => numeric2,
            Op::Return => give_back;
            Op::Special(Special::This) => special, Op::NewObject(0) => new_object, Op::NewArray(0) => new_array,
            Op::DeclareCell(0) => declare_cell, Op::CopyCell(0) => copy_cell, Op::SetGlobal(0) => set_global,
            Op::Regex(0) => regex, Op::AddPrivate => add_private, Op::GetSuper => get_super,
            Op::SuperCall(0) => super_call, Op::InitFields => init_fields, Op::InitThis => init_this,
            Op::ForInNext(0) => for_in_next, Op::CallSpread => call_spread, Op::Typeof => type_of,
            Op::SetProp(0) => set_prop, Op::SetIndex => set_index, Op::In => is_in, Op::IterNext(0) => iter_next,
            Op::New(0) => make_new, Op::Call(0) => call, Op::ReturnUndefined => give_nothing,
            Op::ArgsLength => args_length, Op::ArgsItem => args_item, Op::Append => append,
            Op::NameFunction(0) => name_function, Op::DefineMethod(0, true) => define_method,
            Op::CopyProps => copy_props, Op::GetPrivate => get_private, Op::SetPrivate => set_private,
            Op::SuperBase => super_base, Op::BindThisLocal(0) => bind_this, Op::TakeItems(0, 0) => take_items,
            Op::ToList => list_made, Op::Concat(0) => join, Op::Instanceof => instance_of,
            Op::WithFind(0) => with_find, Op::GetWith(0) => get_with, Op::Iterate => iterate,
            Op::IterClose => iter_close, Op::Choose(0) => choose, Op::Own => own;
            prepare, finish, finish_with, miss_prop, miss_local_prop, miss_this_prop, miss_method, other_index, set_other_index, miss_set_prop, add_other, call_rest, end_new, end_new_with, call_native, call_through, call_machine, call_bound, call_apply, ask_private, end_args, end_args_with
        }
    };
}

macro_rules! handlers {
    ($abi:literal; $($op:expr => $name:ident),+; $($wide_op:expr => $wide:ident),+; $($slow:ident),+) => {
        mod by_op {
            use super::*;
            $(handlers!(% $abi, $name);)+
            $(handlers!(apart $abi, [] $wide);)+
            $(handlers!(apart $abi, [#[cold]] $slow);)+
            /// The function that was called first has ended.
            #[inline(never)]
            pub(super) unsafe extern $abi fn done(
                _: *mut Vm,
                _: *const Op,
                _: *mut Value,
                _: *mut Value,
                _: *const Linked,
                _: *const u32,
            ) {
            }
            /// SAFETY: as for the others. Were it part of them, each would have
            /// to make room for what only this one needs.
            #[cold]
            #[inline(never)]
            pub(super) unsafe extern $abi fn leave(
                vm: *mut Vm,
                ip: *const Op,
                sp: *mut Value,
                base: *mut Value,
                linked: *const Linked,
                upper: *const u32,
            ) {
                unsafe { Now { vm, ip, sp, base, linked, upper }.leave() }
            }
        }
        static ALL: [Handler; 256] = {
            let mut all = [by_op::leave as Handler; 256];
            let mut seen = [false; 256];
            $(
                // Rust does not promise where it keeps this number. If it was
                // not in the first byte, two would be the same.
                assert!(!seen[tag(&$op) as usize]);
                seen[tag(&$op) as usize] = true;
                all[tag(&$op) as usize] = by_op::$name;
            )+
            $(
                assert!(!seen[tag(&$wide_op) as usize]);
                seen[tag(&$wide_op) as usize] = true;
                all[tag(&$wide_op) as usize] = by_op::$wide;
            )+
            all
        };
    };
    (apart $abi:literal, [$($more:tt)*] $name:ident) => {
        $($more)*
        pub(super) unsafe extern $abi fn $name(
            vm: *mut Vm,
            ip: *const Op,
            sp: *mut Value,
            base: *mut Value,
            linked: *const Linked,
            upper: *const u32,
        ) {
            #[inline(never)]
            unsafe extern $abi fn work(
                vm: *mut Vm,
                ip: *const Op,
                sp: *mut Value,
                base: *mut Value,
                linked: *const Linked,
                upper: *const u32,
            ) -> Way {
                let before = Now { vm, ip, sp, base, linked, upper };
                let mut s = before;
                // SAFETY: as below.
                unsafe {
                    let then = s.$name();
                    s.way(then, &before)
                }
            }
            // SAFETY: as below. Nothing may be on the stack here.
            unsafe {
                let way = work(vm, ip, sp, base, linked, upper);
                if !way.ip.is_null() {
                    Now { vm, ip: way.ip, sp: way.sp, base, linked, upper }.go();
                } else if let Some((now, next)) = (*vm).quick.way {
                    now.run(next);
                }
            }
        }
    };
    (% $abi:literal, $name:ident) => {
        pub(super) unsafe extern $abi fn $name(
            vm: *mut Vm,
            ip: *const Op,
            sp: *mut Value,
            base: *mut Value,
            linked: *const Linked,
            upper: *const u32,
        ) {
            let mut s = Now { vm, ip, sp, base, linked, upper };
            // SAFETY: only reached for its own instruction, from `Vm::quick`,
            // where everything in `Now` is true.
            unsafe {
                let then = s.$name();
                s.follow(then);
            }
        }
    };
}

// Six arguments in registers, on Windows as well.
#[cfg(target_arch = "x86_64")]
instructions!("sysv64-unwind");
#[cfg(not(target_arch = "x86_64"))]
instructions!("C-unwind");

/// Which instruction it is, as a number.
const fn tag(op: &Op) -> u8 {
    // SAFETY: inside of it. See `ALL` for what it is.
    unsafe { std::ptr::from_ref(op).cast::<u8>().read() }
}

/// Whether a condition is met.
#[inline(always)]
fn quick_truth(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Undefined | Value::Null => false,
        Value::Obj(_) => true,
        Value::Num(n) => *n != 0.0 && !n.is_nan(),
        v => v.truthy(),
    }
}

/// `===`
#[inline(always)]
fn quick_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Obj(a), Value::Obj(b)) => a == b,
        (Value::Num(x), Value::Num(y)) => x == y || x.is_nan() && a.strict_eq(b),
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (a, b) => a.strict_eq(b),
    }
}

/// `==`, if no conversion is needed.
#[inline(always)]
fn quick_equal(a: &Value, b: &Value) -> Option<bool> {
    use Value::{Bool, Null, Num, Obj, Str, Undefined};
    match (a, b) {
        (Undefined | Null, Undefined | Null) => Some(true),
        (Undefined | Null, Obj(_) | Str(_) | Bool(_)) | (Obj(_) | Str(_) | Bool(_), Undefined | Null) => Some(false),
        (Num(x), Num(y)) => Some(x == y || x.is_nan() && a.strict_eq(b)),
        (Obj(x), Obj(y)) => Some(x == y),
        (Str(_), Str(_)) | (Bool(_), Bool(_)) => Some(a.strict_eq(b)),
        _ => None,
    }
}

/// The operands of the instruction that is being done.
macro_rules! operands {
    ($s:ident, $op:ident $args:tt) => {
        let Op::$op $args = *$s.ip else { std::hint::unreachable_unchecked() };
    };
}

/// Two numbers become one value.
macro_rules! of_numbers {
    ($($name:ident($a:ident, $b:ident) => $v:expr;)+) => {
        $(
            #[inline(always)]
            unsafe fn $name(&mut self) -> Then {
                unsafe {
                    let (Value::Num($a), Value::Num($b)) = (self.top(2), self.top(1)) else { return Leave };
                    let ($a, $b) = (*$a, *$b);
                    self.sp = self.sp.sub(1);
                    $v.put(self.sp.sub(1));
                    Next
                }
            }
        )+
    };
}

/// Goes elsewhere unless this is true for two numbers.
macro_rules! unless {
    ($($name:ident: $op:ident($a:ident, $b:ident) => $v:expr;)+) => {
        $(
            #[inline(always)]
            unsafe fn $name(&mut self) -> Then {
                unsafe {
                    operands!(self, $op(t));
                    let (Value::Num($a), Value::Num($b)) = (self.top(2), self.top(1)) else { return Leave };
                    let yes = $v;
                    self.sp = self.sp.sub(2);
                    if yes { Next } else { self.jump_to(t) }
                }
            }
        )+
    };
}

/// Puts a value there that is the same every time.
macro_rules! fixed {
    ($($name:ident => $v:expr;)+) => {
        $(
            #[inline(always)]
            unsafe fn $name(&mut self) -> Then {
                unsafe { self.push($v) }
            }
        )+
    };
}

// SAFETY for all of it: see the top of this file.
impl Now {
    // ---- Going on ----

    #[inline(always)]
    unsafe fn follow(mut self, then: Then) {
        unsafe {
            match then {
                Next => {
                    self.ip = self.ip.add(1);
                    self.go();
                }
                Stay => self.go(),
                Leave => self.run(by_op::leave),
                Done => {}
                Go(f) => self.run(f),
            }
        }
    }

    /// The same for somebody who goes on for this one, which began at `before`.
    #[inline(always)]
    unsafe fn way(mut self, then: Then, before: &Now) -> Way {
        unsafe {
            if let Next = then {
                self.ip = self.ip.add(1);
            }
            let next = match then {
                Next | Stay => {
                    if (self.base, self.linked, self.upper) == (before.base, before.linked, before.upper) {
                        return Way { ip: self.ip, sp: self.sp };
                    }
                    ALL[usize::from(self.ip.cast::<u8>().read())]
                }
                Leave => by_op::leave,
                Done => by_op::done,
                Go(f) => f,
            };
            (*self.vm).quick.way = Some((self, next));
            Way { ip: std::ptr::null(), sp: self.sp }
        }
    }

    /// Does the instruction at `ip`, and all that follow.
    #[inline(always)]
    unsafe fn go(self) {
        unsafe {
            if cfg!(debug_assertions) {
                debug_assert!(self.pc() < self.code().code.ops.len());
                (*self.vm).quick.next = Some(self);
                return;
            }
            self.run(ALL[usize::from(self.ip.cast::<u8>().read())]);
        }
    }

    #[inline(always)]
    unsafe fn run(self, f: Handler) {
        unsafe { f(self.vm, self.ip, self.sp, self.base, self.linked, self.upper) }
    }

    /// `execute` goes on with the instruction at `ip`.
    #[inline(never)]
    unsafe fn leave(self) {
        unsafe {
            self.store();
            let vm = self.vm();
            vm.pc = self.pc();
            vm.quick.left = Some((CodeRef::to(self.linked), self.upper));
        }
    }

    // ---- What everything is made of ----

    /// Nobody holds on to what this gives for longer than until the next one.
    #[inline(always)]
    unsafe fn vm<'a>(&self) -> &'a mut Vm {
        unsafe { &mut *self.vm }
    }

    #[inline(always)]
    unsafe fn code<'a>(&self) -> &'a Linked {
        unsafe { &*self.linked }
    }

    #[inline(always)]
    unsafe fn pc(&self) -> usize {
        unsafe { self.ip.offset_from((*self.linked).ops) as usize }
    }

    /// Everybody else looks for it there.
    #[inline(always)]
    unsafe fn store(&self) {
        unsafe {
            let vm = self.vm();
            vm.stack.set_len(self.sp.offset_from(vm.stack.as_ptr()) as usize);
        }
    }

    /// Takes over what somebody else has done to the stack.
    #[inline(always)]
    unsafe fn load(&mut self) {
        unsafe {
            let vm = self.vm();
            self.sp = vm.stack.as_mut_ptr().add(vm.stack.len());
        }
    }

    #[inline(always)]
    unsafe fn seen(&self, at: *const Value) {
        unsafe {
            if self.code().is_warm.get() {
                self.code().heat.note(self.pc(), seen::of(&*at));
            }
        }
    }

    #[inline(always)]
    unsafe fn is_at_end(&self) -> bool {
        unsafe { self.sp as usize == (*self.vm).quick.end }
    }

    /// The value `n` below the top; 1 is the top itself.
    #[inline(always)]
    unsafe fn top<'a>(&self, n: usize) -> &'a Value {
        unsafe { &*self.sp.sub(n) }
    }

    #[inline(always)]
    unsafe fn local(&self, i: u32) -> *mut Value {
        unsafe { self.base.add(i as usize) }
    }

    #[inline(always)]
    unsafe fn push(&mut self, v: Value) -> Then {
        unsafe {
            if self.is_at_end() {
                return Leave;
            }
            v.put(self.sp);
            self.sp = self.sp.add(1);
            Next
        }
    }

    #[inline(always)]
    unsafe fn copy(&mut self, from: *const Value) -> Then {
        unsafe {
            if self.is_at_end() {
                return Leave;
            }
            Value::copy_to(from, self.sp);
            self.sp = self.sp.add(1);
            Next
        }
    }

    /// The same for something that is noted.
    #[inline(always)]
    unsafe fn copy_seen(&mut self, from: *const Value) -> Then {
        unsafe {
            self.seen(from);
            self.copy(from)
        }
    }

    #[inline(always)]
    unsafe fn forget(&mut self, n: usize) {
        for _ in 0..n {
            unsafe {
                self.sp = self.sp.sub(1);
                if (*self.sp).owns() {
                    self.sp.drop_in_place();
                }
            }
        }
    }

    /// `v` takes the place of the last `n` values.
    #[inline(always)]
    unsafe fn instead(&mut self, n: usize, v: Value) -> Then {
        unsafe {
            self.forget(n);
            v.put(self.sp);
            self.sp = self.sp.add(1);
            Next
        }
    }

    /// The same with a copy of a value that is noted and lies somewhere in the
    /// heap. It never goes through a register or a variable in parts, for
    /// which the processor would have to wait.
    #[inline(always)]
    unsafe fn instead_seen(&mut self, n: usize, from: *const Value) -> Then {
        unsafe {
            self.seen(from);
            self.forget(n);
            self.copy(from)
        }
    }

    #[inline(always)]
    unsafe fn jump_to(&mut self, t: u32) -> Then {
        unsafe { self.ip = (*self.linked).ops.add(t as usize) };
        Stay
    }

    #[inline(always)]
    unsafe fn cell(&self, i: u32) -> Option<CellId> {
        unsafe { if let Value::Cell(c) = &*self.local(i) { Some(*c) } else { None } }
    }

    #[inline(always)]
    unsafe fn above(&self, i: u32) -> CellId {
        unsafe { CellId(*self.upper.add(i as usize)) }
    }

    // ---- Values ----

    fixed! {
        null => Value::Null;
        yes => Value::Bool(true);
        no => Value::Bool(false);
    }

    #[inline(always)]
    unsafe fn undefined(&mut self) -> Then {
        unsafe {
            // `x === undefined` is one of the most frequent questions.
            if let next @ (Op::UnlessEq(t) | Op::UnlessNe(t)) = *self.ip.add(1) {
                let yes = self.top(1).is_undefined() == matches!(next, Op::UnlessEq(_));
                self.forget(1);
                self.ip = self.ip.add(1);
                return if yes { Next } else { self.jump_to(t) };
            }
            self.push(Value::Undefined)
        }
    }

    #[inline(always)]
    unsafe fn nop(&mut self) -> Then {
        Next
    }

    #[inline(always)]
    unsafe fn int(&mut self) -> Then {
        unsafe {
            operands!(self, Int(i));
            self.push(Value::Num(f64::from(i)))
        }
    }

    #[inline(always)]
    unsafe fn constant(&mut self) -> Then {
        unsafe {
            operands!(self, Const(i));
            self.copy(&raw const self.code().consts[i as usize])
        }
    }

    #[inline(always)]
    unsafe fn special(&mut self) -> Then {
        unsafe {
            operands!(self, Special(s));
            if let Special::This = s {
                return self.copy(self.base.sub(1));
            }
            if self.is_at_end() {
                return Leave;
            }
            self.store();
            let v = self.vm().special(s);
            self.push(v)
        }
    }

    #[inline(always)]
    unsafe fn closure(&mut self) -> Then {
        unsafe {
            operands!(self, Closure(i));
            if self.is_at_end() {
                return Leave;
            }
            self.store();
            let f = self.vm().make_closure(self.code(), i);
            self.push(Value::Obj(f))
        }
    }

    #[inline(always)]
    unsafe fn prologue(&mut self) -> Then {
        if unsafe { self.code().prepares } { Go(by_op::prepare) } else { Next }
    }

    /// Whether a built-in function may work with its `this`.
    unsafe fn own(&mut self) -> Then {
        unsafe {
            let Value::Obj(f) = &*self.base.sub(2) else { return Leave };
            let Kind::Function(c) = self.vm().heap.kind(*f) else { return Leave };
            if c.extra != crate::object::Extra::Own || self.vm().has_owned(c.home, &*self.base.sub(1)) {
                Next
            } else {
                Leave
            }
        }
    }

    unsafe fn prepare(&mut self) -> Then {
        unsafe {
            self.store();
            self.vm().prologue(&self.code().code);
        }
        Next
    }

    #[inline(always)]
    unsafe fn new_object(&mut self) -> Then {
        unsafe {
            operands!(self, NewObject(n));
            if self.is_at_end() {
                return Leave;
            }
            self.store();
            let o = self.vm().make_with(Proto::Object, || Kind::Ordinary);
            self.vm().heap.get_mut(o).slots.reserve_exact(n as usize);
            self.push(Value::Obj(o))
        }
    }

    #[inline(always)]
    unsafe fn make_object(&mut self) -> Then {
        unsafe {
            operands!(self, MakeObject(n, i));
            if self.is_at_end() {
                return Leave;
            }
            self.store();
            self.vm().make_object(self.code(), n as usize, i);
            self.load();
            Next
        }
    }

    #[inline(always)]
    unsafe fn new_array(&mut self) -> Then {
        unsafe {
            operands!(self, NewArray(n));
            if self.is_at_end() {
                return Leave;
            }
            self.store();
            let vm = self.vm();
            let items = vm.take_top(n as usize);
            let a = vm.make_with(Proto::Array, || Kind::Array(items));
            self.load();
            self.push(Value::Obj(a))
        }
    }

    // ---- The stack ----

    #[inline(always)]
    unsafe fn pop(&mut self) -> Then {
        unsafe { self.forget(1) };
        Next
    }

    #[inline(always)]
    unsafe fn dup(&mut self) -> Then {
        unsafe { self.copy(self.sp.sub(1)) }
    }

    #[inline(always)]
    unsafe fn dup2(&mut self) -> Then {
        unsafe {
            if self.vm().quick.end - self.sp as usize <= size_of::<Value>() {
                return Leave;
            }
            self.copy(self.sp.sub(2));
            self.copy(self.sp.sub(2))
        }
    }

    #[inline(always)]
    unsafe fn nip(&mut self) -> Then {
        unsafe {
            self.sp = self.sp.sub(1);
            let to = self.sp.sub(1);
            if (*to).owns() {
                to.drop_in_place();
            }
            Value::move_to(self.sp, to);
        }
        Next
    }

    #[inline(always)]
    unsafe fn swap(&mut self) -> Then {
        unsafe { self.sp.sub(1).swap(self.sp.sub(2)) };
        Next
    }

    #[inline(always)]
    unsafe fn rot3(&mut self) -> Then {
        unsafe { std::slice::from_raw_parts_mut(self.sp.sub(3), 3).rotate_right(1) };
        Next
    }

    #[inline(always)]
    unsafe fn rot4(&mut self) -> Then {
        unsafe { std::slice::from_raw_parts_mut(self.sp.sub(4), 4).rotate_right(1) };
        Next
    }

    // ---- Variables ----

    #[inline(always)]
    unsafe fn get_local(&mut self) -> Then {
        unsafe {
            operands!(self, GetLocal(i));
            self.copy(self.local(i))
        }
    }

    #[inline(always)]
    unsafe fn get_locals(&mut self) -> Then {
        unsafe {
            operands!(self, GetLocals(a, b));
            if self.vm().quick.end - self.sp as usize <= size_of::<Value>() {
                return Leave;
            }
            Value::copy_to(self.local(a.into()), self.sp);
            Value::copy_to(self.local(b.into()), self.sp.add(1));
            self.sp = self.sp.add(2);
            Next
        }
    }

    #[inline(always)]
    unsafe fn get_local_check(&mut self) -> Then {
        unsafe {
            operands!(self, GetLocalCheck(i));
            if (*self.local(i)).is_empty() { Leave } else { self.copy(self.local(i)) }
        }
    }

    #[inline(always)]
    unsafe fn set_local(&mut self) -> Then {
        unsafe {
            operands!(self, SetLocal(i));
            self.sp = self.sp.sub(1);
            let to = self.local(i);
            if (*to).owns() {
                to.drop_in_place();
            }
            Value::move_to(self.sp, to);
            Next
        }
    }

    #[inline(always)]
    unsafe fn declare(&mut self) -> Then {
        unsafe {
            operands!(self, Declare(i));
            *self.local(i) = Value::Empty;
            Next
        }
    }

    #[inline(always)]
    unsafe fn declare_cell(&mut self) -> Then {
        unsafe {
            operands!(self, DeclareCell(i));
            let c = self.vm().heap.new_cell(Value::Empty);
            *self.local(i) = Value::Cell(c);
            Next
        }
    }

    #[inline(always)]
    unsafe fn copy_cell(&mut self) -> Then {
        unsafe {
            operands!(self, CopyCell(i));
            let Some(c) = self.cell(i) else { return Leave };
            let v = self.vm().heap.cell(c).clone();
            *self.local(i) = Value::Cell(self.vm().heap.new_cell(v));
            Next
        }
    }

    #[inline(always)]
    unsafe fn get_cell(&mut self) -> Then {
        unsafe {
            operands!(self, GetCell(i));
            let Some(c) = self.cell(i) else { return Leave };
            self.copy_seen(self.vm().heap.cell(c))
        }
    }

    #[inline(always)]
    unsafe fn get_cell_check(&mut self) -> Then {
        unsafe {
            operands!(self, GetCellCheck(i));
            let Some(c) = self.cell(i) else { return Leave };
            let from = self.vm().heap.cell(c);
            if from.is_empty() { Leave } else { self.copy_seen(from) }
        }
    }

    #[inline(always)]
    unsafe fn set_cell(&mut self) -> Then {
        unsafe {
            operands!(self, SetCell(i));
            let Some(c) = self.cell(i) else { return Leave };
            self.sp = self.sp.sub(1);
            self.vm().heap.set_cell(c, self.sp.read());
            Next
        }
    }

    #[inline(always)]
    unsafe fn get_up(&mut self) -> Then {
        unsafe {
            operands!(self, GetUp(i));
            self.copy_seen(self.vm().heap.cell(self.above(i)))
        }
    }

    #[inline(always)]
    unsafe fn get_up_free(&mut self) -> Then {
        unsafe {
            operands!(self, GetUpFree(i));
            if self.vm().quick.end - self.sp as usize <= size_of::<Value>() {
                return Leave;
            }
            let from: *const Value = self.vm().heap.cell(self.above(i));
            self.seen(from);
            Value::copy_to(from, self.sp);
            Value::Undefined.put(self.sp.add(1));
            self.sp = self.sp.add(2);
            Next
        }
    }

    unsafe fn args_length(&mut self) -> Then {
        unsafe {
            let Some(args) = self.vm().frames.last().and_then(|f| f.args.as_ref()) else { return Leave };
            self.push(Value::Num(args.len() as f64))
        }
    }

    unsafe fn args_item(&mut self) -> Then {
        unsafe {
            let Some(from) = self.vm().args_item(self.top(1)) else { return Leave };
            self.seen(from);
            Value::copy_to(from, self.sp.sub(1));
            Next
        }
    }

    #[inline(always)]
    unsafe fn unless_local(&mut self) -> Then {
        unsafe {
            operands!(self, UnlessLocal(a, t));
            if quick_truth(&*self.local(a.into())) { Next } else { self.jump_to(t) }
        }
    }

    #[inline(always)]
    unsafe fn keep_local(&mut self) -> Then {
        unsafe {
            operands!(self, KeepLocal(i));
            let to = self.local(i);
            if (*to).owns() {
                to.drop_in_place();
            }
            Value::copy_to(self.sp.sub(1), to);
            Next
        }
    }

    #[inline(always)]
    unsafe fn get_up_check(&mut self) -> Then {
        unsafe {
            operands!(self, GetUpCheck(i));
            let from = self.vm().heap.cell(self.above(i));
            if from.is_empty() { Leave } else { self.copy_seen(from) }
        }
    }

    #[inline(always)]
    unsafe fn set_up(&mut self) -> Then {
        unsafe {
            operands!(self, SetUp(i));
            self.sp = self.sp.sub(1);
            self.vm().heap.set_cell(self.above(i), self.sp.read());
            Next
        }
    }

    #[inline(always)]
    unsafe fn get_global(&mut self) -> Then {
        unsafe {
            operands!(self, GetGlobal(i));
            let from = self.vm().global_at(self.code(), i);
            if from.is_null() { Leave } else { self.copy_seen(from) }
        }
    }

    #[inline(always)]
    unsafe fn get_global_or_undefined(&mut self) -> Then {
        unsafe {
            operands!(self, GetGlobalOrUndefined(i));
            let from = self.vm().global_at(self.code(), i);
            if from.is_null() { Leave } else { self.copy_seen(from) }
        }
    }

    unsafe fn set_global(&mut self) -> Then {
        unsafe {
            operands!(self, SetGlobal(i));
            if !self.vm().set_global_quickly(self.code(), i, self.top(1)) {
                return Leave;
            }
            self.forget(1);
            Next
        }
    }

    // ---- Jumps ----

    #[inline(always)]
    unsafe fn end_finally(&mut self) -> Then {
        unsafe {
            operands!(self, EndFinally(table));
            let Value::Num(kind) = *self.top(1) else { return Leave };
            if kind < 0.0 {
                return Leave;
            }
            self.sp = self.sp.sub(1);
            if kind == 0.0 {
                return self.pop();
            }
            self.jump_to(self.code().code.exits[table as usize][kind as usize - 1])
        }
    }

    #[inline(always)]
    unsafe fn jump(&mut self) -> Then {
        unsafe {
            operands!(self, Jump(t));
            self.jump_to(t)
        }
    }

    #[inline(always)]
    unsafe fn go_round(&mut self) -> Then {
        unsafe {
            operands!(self, Loop(t));
            if self.vm().may_go_on() && self.code().beat_quietly() { self.jump_to(t) } else { Leave }
        }
    }

    #[inline(always)]
    unsafe fn choose(&mut self) -> Then {
        unsafe {
            operands!(self, Choose(i));
            let choice = &self.code().code.choices[i as usize];
            let place = choice.find(self.top(1));
            self.jump_to(choice.targets[place as usize])
        }
    }

    #[inline(always)]
    unsafe fn jump_if_false(&mut self) -> Then {
        unsafe {
            operands!(self, JumpIfFalse(t));
            let yes = quick_truth(self.top(1));
            self.forget(1);
            if yes { Next } else { self.jump_to(t) }
        }
    }

    #[inline(always)]
    unsafe fn jump_if_true(&mut self) -> Then {
        unsafe {
            operands!(self, JumpIfTrue(t));
            let yes = quick_truth(self.top(1));
            self.forget(1);
            if yes { self.jump_to(t) } else { Next }
        }
    }

    #[inline(always)]
    unsafe fn jump_or_pop(&mut self, jump: bool, t: u32) -> Then {
        unsafe { if jump { self.jump_to(t) } else { self.pop() } }
    }

    #[inline(always)]
    unsafe fn and_jump(&mut self) -> Then {
        unsafe {
            operands!(self, AndJump(t));
            self.jump_or_pop(!quick_truth(self.top(1)), t)
        }
    }

    #[inline(always)]
    unsafe fn or_jump(&mut self) -> Then {
        unsafe {
            operands!(self, OrJump(t));
            self.jump_or_pop(quick_truth(self.top(1)), t)
        }
    }

    #[inline(always)]
    unsafe fn nullish_jump(&mut self) -> Then {
        unsafe {
            operands!(self, NullishJump(t));
            self.jump_or_pop(!self.top(1).is_nullish(), t)
        }
    }

    #[inline(always)]
    unsafe fn jump_if_nullish(&mut self) -> Then {
        unsafe {
            operands!(self, JumpIfNullish(t));
            if !self.top(1).is_nullish() {
                return Next;
            }
            self.sp = self.sp.sub(1);
            self.jump_to(t)
        }
    }

    #[inline(always)]
    unsafe fn jump_if_no_function(&mut self) -> Then {
        unsafe {
            operands!(self, JumpIfNoFunction(t));
            if !self.top(2).is_nullish() {
                return Next;
            }
            self.forget(2);
            self.jump_to(t)
        }
    }

    #[inline(always)]
    unsafe fn require_object(&mut self) -> Then {
        if unsafe { self.top(1) }.is_nullish() { Leave } else { Next }
    }

    #[inline(always)]
    unsafe fn jump_if_defined(&mut self) -> Then {
        unsafe {
            operands!(self, JumpIfDefined(t));
            self.jump_or_pop(!self.top(1).is_undefined(), t)
        }
    }

    unless! {
        unless_lt: UnlessLt(a, b) => a < b;
        unless_le: UnlessLe(a, b) => a <= b;
        unless_gt: UnlessGt(a, b) => a > b;
        unless_ge: UnlessGe(a, b) => a >= b;
    }

    #[inline(always)]
    unsafe fn unless_eq(&mut self) -> Then {
        unsafe {
            operands!(self, UnlessEq(t));
            let yes = quick_same(self.top(2), self.top(1));
            self.forget(2);
            if yes { Next } else { self.jump_to(t) }
        }
    }

    #[inline(always)]
    unsafe fn unless_ne(&mut self) -> Then {
        unsafe {
            operands!(self, UnlessNe(t));
            let yes = quick_same(self.top(2), self.top(1));
            self.forget(2);
            if yes { self.jump_to(t) } else { Next }
        }
    }

    // ---- Operators ----

    #[inline(always)]
    unsafe fn add(&mut self) -> Then {
        unsafe {
            let (Value::Num(a), Value::Num(b)) = (self.top(2), self.top(1)) else { return Go(by_op::add_other) };
            let sum = Value::Num(*a + *b);
            self.sp = self.sp.sub(1);
            sum.put(self.sp.sub(1));
            Next
        }
    }

    /// Texts, also with something that has only one way to become one.
    unsafe fn add_other(&mut self) -> Then {
        unsafe {
            let (vm, a, b) = (self.vm(), self.top(2), self.top(1));
            let is_simple = |v: &Value| {
                matches!(v, Value::Str(_) | Value::Num(_) | Value::Bool(_) | Value::Undefined | Value::Null)
                    && !v.is_all()
            };
            let has_text = matches!(a, Value::Str(_)) || matches!(b, Value::Str(_));
            if !has_text || !is_simple(a) || !is_simple(b) {
                return Leave;
            }
            let (Ok(x), Ok(y)) = (vm.to_str(a), vm.to_str(b)) else { return Leave };
            if x.len() + y.len() > crate::value::MAX_STRING {
                return Leave;
            }
            let Ok(sum) = vm.concat(&x, &y) else { return Leave };
            self.code().heat.note(self.pc(), seen::OTHER);
            self.instead(2, Value::Str(sum))
        }
    }

    of_numbers! {
        sub(a, b) => Value::Num(a - b);
        mul(a, b) => Value::Num(a * b);
        div(a, b) => Value::Num(a / b);
        rem(a, b) => Value::Num(crate::vm::number_math(Op::Rem, a, b));
        lt(a, b) => Value::Bool(a < b);
        le(a, b) => Value::Bool(a <= b);
        gt(a, b) => Value::Bool(a > b);
        ge(a, b) => Value::Bool(a >= b);
        bit_and(a, b) => Value::Num(f64::from(to_int32(a) & to_int32(b)));
        bit_or(a, b) => Value::Num(f64::from(to_int32(a) | to_int32(b)));
        bit_xor(a, b) => Value::Num(f64::from(to_int32(a) ^ to_int32(b)));
        shl(a, b) => Value::Num(f64::from(to_int32(a) << (to_int32(b) & 31)));
        shr(a, b) => Value::Num(f64::from(to_int32(a) >> (to_int32(b) & 31)));
        ushr(a, b) => Value::Num(f64::from(to_int32(a) as u32 >> (to_int32(b) & 31)));
    }

    #[inline(always)]
    unsafe fn strict_eq(&mut self) -> Then {
        unsafe { self.instead(2, Value::Bool(quick_same(self.top(2), self.top(1)))) }
    }

    #[inline(always)]
    unsafe fn strict_ne(&mut self) -> Then {
        unsafe { self.instead(2, Value::Bool(!quick_same(self.top(2), self.top(1)))) }
    }

    #[inline(always)]
    unsafe fn loose_eq(&mut self) -> Then {
        unsafe {
            let Some(yes) = quick_equal(self.top(2), self.top(1)) else { return Leave };
            self.instead(2, Value::Bool(yes))
        }
    }

    #[inline(always)]
    unsafe fn loose_ne(&mut self) -> Then {
        unsafe {
            let Some(yes) = quick_equal(self.top(2), self.top(1)) else { return Leave };
            self.instead(2, Value::Bool(!yes))
        }
    }

    #[inline(always)]
    unsafe fn not(&mut self) -> Then {
        unsafe { self.instead(1, Value::Bool(!quick_truth(self.top(1)))) }
    }

    /// Changes a number where it is.
    #[inline(always)]
    unsafe fn change(at: *mut Value, f: impl FnOnce(f64) -> f64) -> Then {
        unsafe {
            let Value::Num(n) = &*at else { return Leave };
            Value::Num(f(*n)).put(at);
        }
        Next
    }

    #[inline(always)]
    unsafe fn neg(&mut self) -> Then {
        unsafe { Self::change(self.sp.sub(1), |n| -n) }
    }

    #[inline(always)]
    unsafe fn bit_not(&mut self) -> Then {
        unsafe { Self::change(self.sp.sub(1), |n| f64::from(!to_int32(n))) }
    }

    #[inline(always)]
    unsafe fn step(&mut self) -> Then {
        unsafe {
            operands!(self, Step(d));
            Self::change(self.sp.sub(1), |n| n + f64::from(d))
        }
    }

    #[inline(always)]
    unsafe fn step_up(&mut self) -> Then {
        unsafe {
            operands!(self, StepUp(i));
            Self::change(self.local(i), |n| n + 1.0)
        }
    }

    #[inline(always)]
    unsafe fn step_down(&mut self) -> Then {
        unsafe {
            operands!(self, StepDown(i));
            Self::change(self.local(i), |n| n - 1.0)
        }
    }

    #[inline(always)]
    unsafe fn numeric(&mut self) -> Then {
        if let Value::Num(_) = unsafe { self.top(1) } { Next } else { Leave }
    }

    #[inline(always)]
    unsafe fn numeric2(&mut self) -> Then {
        unsafe { self.numeric() }
    }

    #[inline(always)]
    unsafe fn type_of(&mut self) -> Then {
        unsafe {
            let v = self.vm().type_name(self.top(1));
            self.instead(1, v)
        }
    }

    #[inline(always)]
    unsafe fn instance_of(&mut self) -> Then {
        unsafe {
            let Some(yes) = self.vm().quick_instance_of(self.top(2), self.top(1)) else { return Leave };
            self.instead(2, Value::Bool(yes))
        }
    }

    // ---- Properties ----

    #[inline(always)]
    unsafe fn get_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetProp(i));
            let from = self.vm().cached_at(self.code(), i, self.top(1));
            if from.is_null() {
                return Go(by_op::miss_prop);
            }
            self.seen(from);
            // Only objects are found there, which need no dropping.
            Value::copy_to(from, self.sp.sub(1));
            Next
        }
    }

    unsafe fn miss_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetProp(i));
            self.look_up(i, self.top(1), 1)
        }
    }

    #[inline(always)]
    unsafe fn get_local_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetLocalProp(a, i));
            let from = self.vm().cached_at(self.code(), i.into(), &*self.local(a.into()));
            if from.is_null() { Go(by_op::miss_local_prop) } else { self.copy_seen(from) }
        }
    }

    unsafe fn miss_local_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetLocalProp(a, i));
            if self.is_at_end() {
                return Leave;
            }
            self.look_up(i.into(), &*self.local(a.into()), 0)
        }
    }

    #[inline(always)]
    unsafe fn get_this_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetThisProp(i));
            let from = self.vm().cached_at(self.code(), i, &*self.base.sub(1));
            if from.is_null() { Go(by_op::miss_this_prop) } else { self.copy_seen(from) }
        }
    }

    unsafe fn miss_this_prop(&mut self) -> Then {
        unsafe {
            operands!(self, GetThisProp(i));
            if self.is_at_end() {
                return Leave;
            }
            self.look_up(i, &*self.base.sub(1), 0)
        }
    }

    /// A property that is not where it was last time. If a function has to be
    /// asked, that runs as if it was called, with its result in the place of
    /// the last `n` values.
    #[inline(always)]
    unsafe fn look_up(&mut self, i: u32, o: &Value, n: usize) -> Then {
        unsafe {
            let (vm, code) = (self.vm(), self.code());
            let Value::Obj(o) = *o else {
                // The length and the methods of texts.
                let Some(v) = vm.cached(code, i, o) else { return Leave };
                code.heat.note(self.pc(), seen::TYPED);
                self.seen(&v);
                return self.instead(n, v);
            };
            let is_length =
                code.places[i as usize].key == crate::realm::k::LENGTH && matches!(vm.heap.kind(o), Kind::Array(_));
            let from = if is_length { std::ptr::null() } else { vm.look_for(code, i, o) };
            if from.is_null() {
                let Some(v) = vm.cached(code, i, &Value::Obj(o)) else { return Leave };
                self.seen(&v);
                return self.instead(n, v);
            }
            match &*from {
                Value::Accessor(Some(g), _) => self.ask(g.obj(), o, n),
                Value::Accessor(None, _) => Leave,
                _ => self.instead_seen(n, from),
            }
        }
    }

    /// Calls a function without arguments. The result takes the place of the
    /// last `n` values, which need no dropping.
    #[inline(always)]
    unsafe fn ask(&mut self, g: Obj, o: Obj, n: usize) -> Then {
        unsafe {
            let (vm, at) = (self.vm(), self.sp.sub(n));
            let Kind::Function(c) = vm.heap.kind(g) else {
                if !self.may_run_native(g, &Value::Obj(o), &Value::Null)
                    || vm.quick.end - self.sp as usize <= 2 * size_of::<Value>()
                {
                    return Leave;
                }
                Value::Obj(g).put(at);
                Value::Obj(o).put(at.add(1));
                self.sp = at.add(2);
                self.store();
                return self.run_native(g, at, 0);
            };
            let Some(l) = c.linked() else { return Leave };
            let (first, o) = (c.upper(), Value::Obj(o));
            if !l.plain || !self.may_enter(&l, at, &o) {
                return Leave;
            }
            Value::Obj(g).put(at);
            o.put(at.add(1));
            self.sp = at.add(2);
            self.enter(g, l, first, at, 0)
        }
    }

    #[inline(always)]
    unsafe fn get_method(&mut self) -> Then {
        unsafe {
            operands!(self, GetMethod(i));
            if self.is_at_end() {
                return Leave;
            }
            let from = self.vm().cached_at(self.code(), i, self.top(1));
            if from.is_null() {
                return Go(by_op::miss_method);
            }
            self.seen(from);
            Value::move_to(self.sp.sub(1), self.sp);
            Value::copy_to(from, self.sp.sub(1));
            self.sp = self.sp.add(1);
            Next
        }
    }

    unsafe fn miss_method(&mut self) -> Then {
        unsafe {
            operands!(self, GetMethod(i));
            let (vm, code, o) = (self.vm(), self.code(), self.top(1));
            let found = match o {
                Value::Obj(o) => Some(vm.look_for(code, i, *o)).filter(|f| !f.is_null()).map(|f| (*f).clone()),
                _ => None,
            };
            let f = match found {
                Some(Value::Accessor(..)) => return Leave,
                Some(f) => f,
                None => {
                    let Some(f) = vm.cached(code, i, o) else { return Leave };
                    if let Value::Str(_) = o {
                        code.heat.note(self.pc(), seen::TYPED);
                    }
                    f
                }
            };
            self.seen(&f);
            Value::move_to(self.sp.sub(1), self.sp);
            f.put(self.sp.sub(1));
            self.sp = self.sp.add(1);
            Next
        }
    }

    #[inline(always)]
    unsafe fn set_prop(&mut self) -> Then {
        unsafe {
            operands!(self, SetProp(i));
            let Value::Obj(o) = *self.top(2) else { return Go(by_op::miss_set_prop) };
            // Mostly nobody wants to know the value any more.
            let is_last = self.is_next(tag(&Op::Pop));
            if !self.vm().set_from(self.code(), i, o, self.sp.sub(1), is_last) {
                return Go(by_op::miss_set_prop);
            }
            if is_last {
                self.sp = self.sp.sub(2);
                self.ip = self.ip.add(1);
                return Next;
            }
            // Below it is an object.
            self.sp = self.sp.sub(1);
            Value::move_to(self.sp, self.sp.sub(1));
            Next
        }
    }

    /// Whether the next instruction is this one.
    #[inline(always)]
    unsafe fn is_next(&self, op: u8) -> bool {
        unsafe { self.ip.add(1).cast::<u8>().read() == op }
    }

    /// If the next instruction only takes the last value away, that is done at
    /// once.
    #[inline(always)]
    unsafe fn without_pop(&mut self) -> Then {
        unsafe {
            if self.is_next(tag(&Op::Pop)) {
                self.forget(1);
                self.ip = self.ip.add(1);
            }
            Next
        }
    }

    unsafe fn miss_set_prop(&mut self) -> Then {
        unsafe {
            operands!(self, SetProp(i));
            let Value::Obj(o) = *self.top(2) else { return Leave };
            let (vm, code) = (self.vm(), self.code());
            if !vm.set_named_plainly(code, i, o, self.top(1)) {
                // Nobody looks at what a setter returns if the value itself is
                // not needed any more.
                if !self.is_next(tag(&Op::Pop)) || self.is_at_end() {
                    return Leave;
                }
                let from = vm.look(o, code.places[i as usize].key);
                if from.is_null() {
                    return Leave;
                }
                let Value::Accessor(_, Some(f)) = &*from else { return Leave };
                return self.tell(f.obj());
            }
            self.sp = self.sp.sub(1);
            Value::move_to(self.sp, self.sp.sub(1));
            Next
        }
    }

    /// `o v → …`: calls a setter.
    unsafe fn tell(&mut self, f: Obj) -> Then {
        unsafe {
            let (vm, at) = (self.vm(), self.sp.sub(2));
            let enter = match vm.heap.kind(f) {
                Kind::Function(c) => {
                    let Some(l) = c.linked() else { return Leave };
                    if !l.plain || !self.may_enter(&l, at, &*at) {
                        return Leave;
                    }
                    Some((l, c.upper()))
                }
                _ if self.may_run_native(f, &*at, &*at.add(1)) => None,
                _ => return Leave,
            };
            Value::move_to(at.add(1), at.add(2));
            Value::move_to(at, at.add(1));
            Value::Obj(f).put(at);
            self.sp = self.sp.add(1);
            match enter {
                Some((l, first)) => self.enter(f, l, first, at, 1),
                None => {
                    self.store();
                    self.run_native(f, at, 1)
                }
            }
        }
    }

    #[inline(always)]
    unsafe fn is_in(&mut self) -> Then {
        unsafe {
            let (key @ (Value::Str(_) | Value::Num(_) | Value::Sym(_)), Value::Obj(o)) = (self.top(2), self.top(1))
            else {
                return Leave;
            };
            let vm = self.vm();
            let Ok(key) = vm.to_key(key) else { return Leave };
            let Some(yes) = vm.has_quickly(*o, key) else { return Leave };
            self.instead(2, Value::Bool(yes))
        }
    }

    #[inline(always)]
    unsafe fn base_key(&mut self) -> Then {
        if let Value::Num(_) | Value::Str(_) | Value::Sym(_) = unsafe { self.top(1) } { Next } else { Leave }
    }

    #[inline(always)]
    unsafe fn key_made(&mut self) -> Then {
        unsafe { self.base_key() }
    }

    // ---- Making objects ----

    #[inline(always)]
    unsafe fn define_prop(&mut self) -> Then {
        unsafe {
            operands!(self, DefineProp(i));
            let Value::Obj(o) = *self.top(2) else { return Leave };
            if !self.vm().define_quickly(self.code(), i, o, self.top(1)) {
                return Leave;
            }
            self.forget(1);
            Next
        }
    }

    unsafe fn define_method(&mut self) -> Then {
        unsafe {
            operands!(self, DefineMethod(kind, listed));
            let (Value::Obj(o), key @ (Value::Str(_) | Value::Sym(_)), f) = (self.top(3), self.top(2), self.top(1))
            else {
                return Leave;
            };
            if kind != crate::code::METHOD || !self.vm().define_method_quickly(*o, key, f, listed) {
                return Leave;
            }
            self.forget(2);
            Next
        }
    }

    unsafe fn name_function(&mut self) -> Then {
        unsafe {
            operands!(self, NameFunction(kind));
            self.vm().name_function(self.top(1), self.top(2), kind);
            Next
        }
    }

    unsafe fn copy_props(&mut self) -> Then {
        unsafe {
            let Value::Obj(to) = *self.top(2) else { return Leave };
            match self.top(1) {
                Value::Obj(from) if self.vm().copy_quickly(*from, to) => {}
                Value::Undefined | Value::Null => {}
                _ => return Leave,
            }
            self.sp = self.sp.sub(1);
            Next
        }
    }

    unsafe fn append(&mut self) -> Then {
        unsafe {
            let Value::Obj(a) = *self.top(2) else { return Leave };
            let vm = self.vm();
            let Kind::Array(items) = vm.heap.kind_mut(a) else { return Leave };
            self.sp = self.sp.sub(1);
            items.push(self.sp.read());
            vm.heap.debt += size_of::<Value>();
            Next
        }
    }

    unsafe fn regex(&mut self) -> Then {
        unsafe {
            operands!(self, Regex(i));
            let Some(r) = self.code().regexes[i as usize].get() else { return Leave };
            if self.is_at_end() {
                return Leave;
            }
            let o = self.vm().regexp_object(r.clone());
            self.push(Value::Obj(o))
        }
    }

    unsafe fn join(&mut self) -> Then {
        unsafe {
            operands!(self, Concat(n));
            let n = n as usize;
            let Some(s) = Str::join(std::slice::from_raw_parts(self.sp.sub(n), n)) else { return Leave };
            self.instead(n, Value::Str(s))
        }
    }

    // ---- Classes ----

    #[inline(always)]
    unsafe fn get_private(&mut self) -> Then {
        unsafe {
            let (Value::Obj(o), Value::Sym(key)) = (self.top(2), self.top(1)) else { return Leave };
            let from = self.vm().private_at(*o, *key);
            if from.is_null() {
                return Leave;
            }
            if let Value::Accessor(..) = &*from {
                return Go(by_op::ask_private);
            }
            self.seen(from);
            self.sp = self.sp.sub(1);
            Value::copy_to(from, self.sp.sub(1));
            Next
        }
    }

    unsafe fn ask_private(&mut self) -> Then {
        unsafe {
            let (Value::Obj(o), Value::Sym(key)) = (self.top(2), self.top(1)) else { return Leave };
            let (o, from) = (*o, self.vm().private_at(*o, *key));
            if from.is_null() {
                return Leave;
            }
            let Value::Accessor(Some(g), _) = &*from else { return Leave };
            self.ask(g.obj(), o, 2)
        }
    }

    unsafe fn set_private(&mut self) -> Then {
        unsafe {
            let (Value::Obj(o), Value::Sym(key)) = (self.top(3), self.top(2)) else { return Leave };
            if !self.vm().set_private_quickly(*o, *key, self.top(1)) {
                return Leave;
            }
            Value::move_to(self.sp.sub(1), self.sp.sub(3));
            self.sp = self.sp.sub(2);
            Next
        }
    }

    unsafe fn add_private(&mut self) -> Then {
        unsafe {
            let (Value::Obj(o), Value::Sym(key)) = (self.top(3), self.top(2)) else { return Leave };
            let heap = &mut self.vm().heap;
            if heap.has(*o, *key) {
                return Leave;
            }
            heap.put(*o, *key, self.top(1).clone(), crate::heap::Flags::WRITABLE);
            self.forget(2);
            Next
        }
    }

    /// `this home key → this prototype key`
    #[inline(always)]
    unsafe fn super_base(&mut self) -> Then {
        unsafe {
            let Value::Obj(home) = *self.top(2) else { return Next };
            let heap = &self.vm().heap;
            if let Kind::Proxy(..) = heap.kind(home) {
                return Leave;
            }
            heap.proto(home).map_or(Value::Null, Value::Obj).put(self.sp.sub(2));
            Next
        }
    }

    /// `this prototype key → value`
    unsafe fn get_super(&mut self) -> Then {
        unsafe {
            let (Value::Obj(p), key @ (Value::Str(_) | Value::Sym(_))) = (self.top(2), self.top(1)) else {
                return Leave;
            };
            let vm = self.vm();
            let Ok(key) = vm.to_key(key) else { return Leave };
            let from = vm.look(*p, key);
            if from.is_null() || matches!(*from, Value::Accessor(..)) {
                return Leave;
            }
            self.instead(3, (*from).clone())
        }
    }

    #[inline(always)]
    unsafe fn bind_this(&mut self) -> Then {
        unsafe {
            operands!(self, BindThisLocal(i));
            let to = self.local(i);
            if !(*to).is_empty() {
                return Leave;
            }
            self.sp = self.sp.sub(1);
            Value::move_to(self.sp, to);
            Next
        }
    }

    /// `this f → this undefined`
    unsafe fn init_fields(&mut self) -> Then {
        unsafe {
            let (Value::Obj(this), Value::Obj(f)) = (self.top(2), self.top(1)) else { return Leave };
            self.init(*this, *f, 1)
        }
    }

    unsafe fn init_this(&mut self) -> Then {
        unsafe {
            let (Value::Obj(this), Some(frame)) = (&*self.base.sub(1), self.vm().frames.last()) else { return Leave };
            self.init(*this, frame.function, 0)
        }
    }

    /// Calls the function that adds the fields of the class to a new object,
    /// if there is one. What it returns takes the place of `n` values.
    #[inline(always)]
    unsafe fn init(&mut self, this: Obj, class: Obj, n: usize) -> Then {
        unsafe {
            let Kind::Function(c) = self.vm().heap.kind(class) else { return Leave };
            match c.fields() {
                Some(f) => self.ask(f, this, n),
                None if self.is_at_end() => Leave,
                None => self.instead(n, Value::Undefined),
            }
        }
    }

    /// `super(…)`: calls the parent for the object that `new` is about.
    unsafe fn super_call(&mut self) -> Then {
        unsafe {
            operands!(self, SuperCall(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let (Value::Obj(f), Value::Obj(target)) = (&*at, &*at.add(1)) else { return Leave };
            let Some(parent) = self.vm().heap.proto(*f) else { return Leave };
            self.construct(parent, *target, at, argc)
        }
    }

    /// Runs a constructor for an object that `target` makes. There is room for
    /// `this` before the arguments.
    #[inline(always)]
    unsafe fn construct(&mut self, mut f: Obj, target: Obj, at: *mut Value, argc: usize) -> Then {
        unsafe {
            let vm = self.vm();
            let (c, l) = loop {
                let Kind::Function(c) = vm.heap.kind(f) else { return Leave };
                let Some(l) = c.linked() else { return Leave };
                // One that nobody has written only calls its parent.
                if !l.code.forwards || c.fields().is_some() {
                    break (c, l);
                }
                let Some(parent) = vm.heap.proto(f) else { return Leave };
                f = parent;
            };
            if !l.makes || l.has_rest || !self.may_run(&l, at) {
                return Leave;
            }
            let first = c.upper();
            // Each is written at once, see `Value::put`.
            if l.code.kind == FunctionKind::DerivedConstructor {
                Value::Empty.put(at.add(1));
            } else {
                self.store();
                let Ok(this) = vm.make_this(target) else { return Leave };
                Value::Obj(this).put(at.add(1));
            }
            Value::Obj(f).put(at);
            let then = self.enter(f, l, first, at, argc);
            if let Some(frame) = vm.frames.last_mut() {
                frame.new_target = Some(target);
            }
            then
        }
    }

    #[inline(always)]
    unsafe fn get_index(&mut self) -> Then {
        unsafe {
            if let (Value::Obj(o), Value::Num(key)) = (self.top(2), self.top(1))
                && let Kind::Array(items) = self.vm().heap.kind(*o)
                && let Some(v) = items.get(*key as usize)
                && *key as usize as f64 == *key
                && !v.is_empty()
            {
                self.seen(v);
                self.sp = self.sp.sub(1);
                Value::copy_to(v, self.sp.sub(1));
                return Next;
            }
            Go(by_op::other_index)
        }
    }

    unsafe fn other_index(&mut self) -> Then {
        unsafe {
            let (vm, code, o, key) = (self.vm(), self.code(), self.top(2), self.top(1));
            let v = if let Value::Num(_) = key
                && let Some(v) = vm.element(o, key)
            {
                if let Value::Obj(o) = o
                    && let Kind::Typed(t) = vm.heap.kind(*o)
                {
                    code.heat.note_element(self.pc(), t.element);
                }
                v
            } else {
                let (Value::Obj(o), Value::Str(_) | Value::Sym(_) | Value::Num(_)) = (o, key) else { return Leave };
                if let (Value::Num(n), Kind::Array(_)) = (key, vm.heap.kind(*o))
                    && *n >= 0.0
                    && *n < f64::from(i32::MAX)
                    && n.fract() == 0.0
                    && vm.holes_are_empty(*o)
                {
                    self.seen(&Value::Undefined);
                    return self.instead(2, Value::Undefined);
                }
                let Ok(name) = vm.to_key(key) else { return Leave };
                let from = vm.look(*o, name);
                if from.is_null() || matches!(*from, Value::Accessor(..)) {
                    return Leave;
                }
                if let Value::Sym(_) = key {
                    code.heat.note_symbol(self.pc());
                }
                return self.instead_seen(2, from);
            };
            self.seen(&v);
            self.instead(2, v)
        }
    }

    #[inline(always)]
    unsafe fn set_index(&mut self) -> Then {
        unsafe {
            let (vm, code) = (self.vm(), self.code());
            if code.is_warm.get()
                && let Value::Obj(o) = self.top(3)
                && let Kind::Typed(t) = vm.heap.kind(*o)
            {
                code.heat.note_element(self.pc(), t.element);
            }
            self.store();
            if !vm.set_element(vm.stack.len()) {
                return Go(by_op::set_other_index);
            }
            // Below it are an object and a number.
            self.sp = self.sp.sub(2);
            Value::move_to(self.sp.add(1), self.sp.sub(1));
            self.without_pop()
        }
    }

    /// The same with a name.
    unsafe fn set_other_index(&mut self) -> Then {
        unsafe {
            let (Value::Obj(o), key @ (Value::Str(_) | Value::Sym(_))) = (self.top(3), self.top(2)) else {
                return Leave;
            };
            let vm = self.vm();
            let Ok(key) = vm.to_key(key) else { return Leave };
            if vm.assign_plainly(*o, key, self.top(1).clone()).is_err() {
                return Leave;
            }
            let v = self.sp.sub(1).read();
            self.sp = self.sp.sub(1);
            self.forget(2);
            v.put(self.sp);
            self.sp = self.sp.add(1);
            Next
        }
    }

    /// `o → o bool`: whether a name inside of `with (o)` means a property.
    unsafe fn with_find(&mut self) -> Then {
        unsafe {
            operands!(self, WithFind(i));
            let Value::Obj(o) = *self.top(1) else { return Leave };
            let (vm, key) = (self.vm(), self.code().places[i as usize].key);
            let Some(found) = vm.has_quickly(o, key) else { return Leave };
            if found && vm.has_quickly(o, crate::realm::k::UNSCOPABLES) != Some(false) {
                return Leave;
            }
            self.push(Value::Bool(found))
        }
    }

    unsafe fn get_with(&mut self) -> Then {
        unsafe {
            operands!(self, GetWith(i));
            let Value::Obj(o) = *self.top(1) else { return Leave };
            let (vm, key) = (self.vm(), self.code().places[i as usize].key);
            if vm.has_quickly(o, key) != Some(true) {
                return Leave;
            }
            let from = vm.place_of(o, key);
            if from.is_null() {
                return Leave;
            }
            Value::copy_to(from, self.sp.sub(1));
            Next
        }
    }

    // ---- Lists ----

    unsafe fn for_in_next(&mut self) -> Then {
        unsafe {
            operands!(self, ForInNext(t));
            let Value::Obj(names) = *self.top(1) else { return Leave };
            if self.is_at_end() {
                return Leave;
            }
            match self.vm().for_in_quickly(names) {
                Some(Some(name)) => self.push(name),
                Some(None) => self.jump_to(t),
                None => Leave,
            }
        }
    }

    unsafe fn take_items(&mut self) -> Then {
        unsafe {
            operands!(self, TakeItems(n, t));
            if self.vm().quick.end - self.sp as usize <= usize::from(n) * size_of::<Value>() {
                return Leave;
            }
            self.store();
            if !self.vm().take_items(n.into()) {
                return self.jump_to(t);
            }
            self.load();
            Next
        }
    }

    unsafe fn list_made(&mut self) -> Then {
        unsafe {
            let Value::Obj(o) = *self.top(1) else { return Leave };
            if self.vm().is_plain_list(o) { Next } else { Leave }
        }
    }

    unsafe fn iterate(&mut self) -> Then {
        unsafe {
            let Value::Obj(o) = *self.top(1) else { return Leave };
            if self.is_at_end() || !self.vm().is_plain_list(o) {
                return Leave;
            }
            self.seen(&Value::Num(0.0));
            self.push(Value::Num(0.0))
        }
    }

    #[inline(always)]
    unsafe fn iter_next(&mut self) -> Then {
        unsafe {
            operands!(self, IterNext(t));
            if self.is_at_end() {
                return Leave;
            }
            if !matches!(self.top(1), Value::Num(_)) {
                self.code().heat.note(self.pc(), seen::TYPED);
            }
            self.store();
            let vm = self.vm();
            match vm.array_step(vm.stack.len()) {
                Some(Some(v)) => {
                    self.seen(&v);
                    self.push(v)
                }
                Some(None) => {
                    self.instead(1, Value::Undefined);
                    self.jump_to(t)
                }
                None if self.top(1).is_undefined() => self.jump_to(t),
                None => Leave,
            }
        }
    }

    #[inline(always)]
    unsafe fn iter_close(&mut self) -> Then {
        unsafe {
            if !matches!(self.top(1), Value::Undefined) {
                return Leave;
            }
            self.forget(2);
            Next
        }
    }

    // ---- Calls ----

    #[inline(always)]
    unsafe fn call(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let Value::Obj(f) = *at else { return Leave };
            let vm = self.vm();
            let c = match vm.heap.kind(f) {
                Kind::Function(c) => c,
                Kind::Native(_) => return Go(by_op::call_native),
                Kind::Bound(_) => return Go(by_op::call_bound),
                _ => return Leave,
            };
            let Some(l) = c.linked() else { return Leave };
            if !l.plain {
                return Go(by_op::call_rest);
            }
            if l.is_ready.get() {
                return Go(by_op::call_machine);
            }
            if !self.may_enter(&l, at, &*at.add(1)) {
                return Leave;
            }
            self.note_call(f);
            self.enter(f, l, c.upper(), at, argc)
        }
    }

    /// Calls what `bind` has made.
    unsafe fn call_bound(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let (vm, Value::Obj(f)) = (self.vm(), &*at) else { return Leave };
            let Kind::Bound(b) = vm.heap.kind(*f) else { return Leave };
            let (target, more) = (b.target, b.args.len());
            if vm.quick.end - self.sp as usize <= (more + 1) * size_of::<Value>() {
                return Leave;
            }
            let enter = match vm.heap.kind(target) {
                Kind::Function(c) => {
                    let Some(l) = c.linked() else { return Leave };
                    if !l.plain || !self.may_enter(&l, self.sp.add(more), &b.this) {
                        return Leave;
                    }
                    Some((l, c.upper()))
                }
                _ if self.may_run_native(
                    target,
                    &b.this,
                    b.args.first().unwrap_or(if argc > 0 { &*at.add(2) } else { &Value::Null }),
                ) =>
                {
                    None
                }
                _ => return Leave,
            };
            self.note_call(*f);
            if (*at.add(1)).owns() {
                at.add(1).drop_in_place();
            }
            for i in (0..argc).rev() {
                Value::move_to(at.add(2 + i), at.add(2 + i + more));
            }
            at.add(1).write(b.this.clone());
            for (i, v) in b.args.iter().enumerate() {
                at.add(2 + i).write(v.clone());
            }
            Value::Obj(target).put(at);
            self.sp = self.sp.add(more);
            match enter {
                Some((l, first)) => self.enter(target, l, first, at, argc + more),
                None => {
                    self.store();
                    self.run_native(target, at, argc + more)
                }
            }
        }
    }

    /// Calls a function that has machine code.
    unsafe fn call_machine(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let Value::Obj(f) = *at else { return Leave };
            let Kind::Function(c) = self.vm().heap.kind(f) else { return Leave };
            let Some(l) = c.linked() else { return Leave };
            if !l.suits(&*at.add(1)) || !self.has_room(&l, at) {
                return Leave;
            }
            self.note_call(f);
            let caller = *self;
            self.enter(f, l, c.upper(), at, argc);
            self.run_ready(caller)
        }
    }

    /// Runs the machine code of the function that has just been entered.
    #[inline(always)]
    unsafe fn run_ready(&mut self, caller: Now) -> Then {
        unsafe {
            self.store();
            let vm = self.vm();
            vm.pc = 0;
            // It may call functions, which use all of this as well.
            let stop = vm.quick.stop;
            let left = vm.run_known(self.code());
            vm.quick.stop = stop;
            vm.set_quick_end();
            let start = vm.stack.as_mut_ptr();
            self.base = start.add(vm.base);
            self.load();
            match left {
                Left::Done(v) => {
                    self.forget(self.sp.offset_from(self.base.sub(2)) as usize);
                    vm.frames.pop();
                    vm.base = vm.frames.last().map_or(0, |f| f.base);
                    (self.base, self.linked) = (start.add(vm.base), caller.linked);
                    (self.upper, self.ip) = (caller.upper, caller.ip);
                    self.seen(&v);
                    self.push(v)
                }
                Left::Error(e) => {
                    vm.quick.error = Some(e);
                    self.ip = self.code().ops.add(vm.pc);
                    Leave
                }
                Left::Refused | Left::GoOn => {
                    self.ip = self.code().ops.add(vm.pc);
                    Stay
                }
            }
        }
    }

    /// Calls a function that gets a list of the arguments after a certain one.
    unsafe fn call_rest(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let Value::Obj(f) = *at else { return Leave };
            let vm = self.vm();
            let Kind::Function(c) = vm.heap.kind(f) else { return Leave };
            let Some(l) = c.linked() else { return Leave };
            let first = c.upper();
            if l.sees_args {
                if !self.may_enter(&l, at, &*at.add(1)) {
                    return Leave;
                }
                self.note_call(f);
                let args: Box<[Value]> = (0..argc).map(|i| (*at.add(2 + i)).clone()).collect();
                let then = self.enter(f, l, first, at, argc);
                if let Some(frame) = vm.frames.last_mut() {
                    frame.args = Some(args);
                }
                return then;
            }
            if l.code.rest.is_none() || !l.simple {
                return Leave;
            }
            if !self.may_enter(&l, at, &*at.add(1)) {
                return Leave;
            }
            self.note_call(f);
            self.enter_with_rest(f, l, first, at, argc)
        }
    }

    /// `enter` for a function that gets a list of what comes after its other
    /// parameters.
    unsafe fn enter_with_rest(&mut self, f: Obj, l: CodeRef, first: *const u32, at: *mut Value, argc: usize) -> Then {
        unsafe {
            let (vm, Some(slot)) = (self.vm(), l.code.rest) else { return Leave };
            let given = argc.min(l.params as usize);
            let from = at.add(2 + given);
            let mut items = Vec::with_capacity(argc - given);
            for i in 0..argc - given {
                items.push(from.add(i).read());
            }
            self.sp = from;
            let list = vm.make_with(Proto::Array, || Kind::Array(items));
            let then = self.enter(f, l, first, at, given);
            Value::Obj(list).put(self.local(slot));
            then
        }
    }

    /// `new` for a function that needs nothing but an object.
    #[inline(always)]
    unsafe fn make_new(&mut self) -> Then {
        unsafe {
            operands!(self, New(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 1);
            let Value::Obj(f) = *at else { return Leave };
            let vm = self.vm();
            let Kind::Function(c) = vm.heap.kind(f) else { return Leave };
            if self.is_at_end() || c.linked().is_none_or(|l| !l.makes) {
                return Leave;
            }
            self.note_call(f);
            self.code().heat.note(self.pc(), seen::OBJ);
            // Room for the object.
            std::ptr::copy(at.add(1), at.add(2), argc);
            self.sp = self.sp.add(1);
            let then = self.construct(f, f, at, argc);
            if let Leave = then {
                std::ptr::copy(at.add(2), at.add(1), argc);
                self.sp = self.sp.sub(1);
            }
            then
        }
    }

    /// Notes who is called, for machine code.
    #[inline(always)]
    unsafe fn note_call(&self, f: Obj) {
        unsafe {
            let (vm, code) = (self.vm(), self.code());
            if code.is_warm.get() && code.heat.note_call(self.pc(), f, &vm.heap) {
                vm.heap.keep(f);
            }
        }
    }

    /// Whether a function that is on the stack at `at` can run without anything
    /// special.
    #[inline(always)]
    unsafe fn may_enter(&self, l: &Linked, at: *mut Value, this: &Value) -> bool {
        unsafe { l.suits(this) && self.may_run(l, at) }
    }

    /// Whether there is room and time for a function of this world.
    #[inline(always)]
    unsafe fn may_run(&self, l: &Linked, at: *mut Value) -> bool {
        unsafe { self.has_room(l, at) && l.beat_quietly() }
    }

    #[inline(always)]
    unsafe fn has_room(&self, l: &Linked, at: *mut Value) -> bool {
        unsafe {
            let vm = self.vm();
            l.realm == vm.realm
                && vm.quick.end - at as usize > (l.locals as usize + 256) * size_of::<Value>()
                && vm.frames.len() + 1 < vm.limits.frames
                && vm.may_go_on()
        }
    }

    /// Goes on with that function, which `may_enter` has allowed.
    #[inline(always)]
    unsafe fn enter(&mut self, f: Obj, l: CodeRef, first: *const u32, at: *mut Value, argc: usize) -> Then {
        unsafe {
            let vm = self.vm();
            if l.loose && !matches!(*at.add(1), Value::Obj(_)) {
                Value::Obj(vm.global).put(at.add(1));
            }
            self.forget(argc.saturating_sub(l.params as usize));
            self.base = at.add(2);
            let top = self.base.add(l.locals as usize);
            while self.sp < top {
                Value::Undefined.put(self.sp);
                self.sp = self.sp.add(1);
            }
            let pc = self.pc() + 1;
            if let Some(caller) = vm.frames.last_mut() {
                caller.pc = pc;
            }
            vm.base = self.base.offset_from(vm.stack.as_ptr()) as usize;
            Frame::push_plain(&mut vm.frames, l, f, vm.base);
            (self.linked, self.upper, self.ip) = (&raw const *l, first, l.ops.add(l.first as usize));
            Stay
        }
    }

    /// Whether a built-in function can run without anything special.
    #[inline(always)]
    unsafe fn may_run_native(&self, f: Obj, this: &Value, first: &Value) -> bool {
        unsafe {
            let vm = self.vm();
            let elsewhere = |v: &Value| matches!(v, Value::Obj(o) if vm.is_abroad(*o));
            let Kind::Native(n) = vm.heap.kind(f) else { return false };
            n.realm == vm.realm
                && !(vm.realms.len() > 1 && (elsewhere(this) || elsewhere(first)))
                && vm.nested <= vm.limits.native
                && !std::ptr::fn_addr_eq(n.f, crate::builtins::function::CALL)
                && !std::ptr::fn_addr_eq(n.f, crate::builtins::function::APPLY)
                && vm.may_go_on()
        }
    }

    /// `f(…list)` for functions that need nothing special.
    unsafe fn call_spread(&mut self) -> Then {
        unsafe {
            let (Value::Obj(f), Value::Obj(list)) = (self.top(3), self.top(1)) else { return Leave };
            self.call_with(*f, self.sp.sub(3), self.sp.sub(2), *list)
        }
    }

    /// `f.apply(this, list)`
    unsafe fn call_apply(&mut self) -> Then {
        unsafe {
            if !matches!(*self.ip, Op::Call(2)) {
                return Leave;
            }
            // `apply f this list`, where the first one gives way.
            let (Value::Obj(f), Value::Obj(list)) = (self.top(3), self.top(1)) else { return Leave };
            let (f, list, at) = (*f, *list, self.sp.sub(4));
            // Holes in it may mean something else there.
            if let Kind::Array(items) = self.vm().heap.kind(list)
                && items.iter().any(Value::is_empty)
            {
                return Leave;
            }
            self.call_with(f, at, at.add(2), list)
        }
    }

    /// Calls a function with a list of arguments, which is on top and has
    /// `this` just below. The result comes to `at`.
    #[inline(always)]
    unsafe fn call_with(&mut self, f: Obj, at: *mut Value, this: *mut Value, list: Obj) -> Then {
        unsafe {
            let vm = self.vm();
            let Kind::Array(items) = vm.heap.kind(list) else { return Leave };
            let argc = items.len();
            if vm.quick.end - self.sp as usize <= (argc + 1) * size_of::<Value>() {
                return Leave;
            }
            let first = match vm.heap.kind(f) {
                Kind::Function(c) => {
                    let Some(l) = c.linked() else { return Leave };
                    let fits = l.plain || l.simple && l.code.rest.is_some();
                    if !fits || !self.may_enter(&l, self.sp.add(argc), &*this) {
                        return Leave;
                    }
                    Some((l, c.upper()))
                }
                _ if self.may_run_native(f, &*this, items.first().unwrap_or(&Value::Null)) => None,
                _ => return Leave,
            };
            if let Value::Obj(first) = *at {
                self.note_call(first);
            }
            Value::Obj(f).put(at);
            Value::move_to(this, at.add(1));
            self.sp = at.add(2);
            let Kind::Array(items) = vm.heap.kind(list) else { return Leave };
            for v in items {
                v.clone().or_undefined().put(self.sp);
                self.sp = self.sp.add(1);
            }
            match first {
                Some((l, first)) if l.plain => self.enter(f, l, first, at, argc),
                Some((l, first)) => self.enter_with_rest(f, l, first, at, argc),
                None => {
                    self.store();
                    self.run_native(f, at, argc)
                }
            }
        }
    }

    unsafe fn call_native(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let vm = self.vm();
            let Value::Obj(f) = *at else { return Leave };
            let Kind::Native(n) = vm.heap.kind(f) else { return Leave };
            if n.realm != vm.realm || vm.nested > vm.limits.native {
                return Leave;
            }
            if std::ptr::fn_addr_eq(n.f, crate::builtins::function::CALL) {
                return Go(by_op::call_through);
            }
            if std::ptr::fn_addr_eq(n.f, crate::builtins::function::APPLY) {
                return Go(by_op::call_apply);
            }
            let place = at.offset_from(vm.stack.as_ptr()) as usize;
            self.store();
            if vm.realms.len() > 1 && vm.abroad(place, argc).is_some() || !vm.may_go_on() {
                return Leave;
            }
            self.note_call(f);
            self.run_native(f, at, argc)
        }
    }

    /// Runs a built-in function that is allowed to, with its arguments on top.
    #[inline(always)]
    unsafe fn run_native(&mut self, f: Obj, at: *mut Value, argc: usize) -> Then {
        unsafe {
            let vm = self.vm();
            let Kind::Native(n) = vm.heap.kind(f) else { return Leave };
            let run = n.f;
            let place = at.offset_from(vm.stack.as_ptr()) as usize;
            vm.pc = self.pc() + 1;
            vm.native_depth += 1;
            let temps = vm.temps.len();
            // It may call functions, which use all of this as well.
            let stop = vm.quick.stop;
            let r = run(vm, crate::vm::Call { base: place + 2, argc, callee: f, new_target: None });
            vm.quick.stop = stop;
            vm.set_quick_end();
            vm.native_depth -= 1;
            if vm.temps.len() > temps {
                vm.temps.truncate(temps);
            }
            let start = vm.stack.as_mut_ptr();
            self.base = start.add(vm.base);
            self.load();
            while self.sp > start.add(place) {
                self.forget(1);
            }
            match r {
                Ok(v) => {
                    self.seen(&v);
                    self.push(v)
                }
                Err(e) => {
                    vm.quick.error = Some(e);
                    self.ip = self.ip.add(1);
                    Leave
                }
            }
        }
    }

    /// `g.call(this, …)`: what `g` needs is one place further up.
    unsafe fn call_through(&mut self) -> Then {
        unsafe {
            operands!(self, Call(argc));
            let argc = argc as usize;
            let at = self.sp.sub(argc + 2);
            let (Value::Obj(f), Value::Obj(g)) = (&*at, &*at.add(1)) else { return Leave };
            let (f, g) = (*f, *g);
            let Kind::Function(c) = self.vm().heap.kind(g) else {
                if argc == 0 || !self.may_run_native(g, &*at.add(2), if argc > 1 { &*at.add(3) } else { &Value::Null })
                {
                    return Leave;
                }
                self.note_call(f);
                std::ptr::copy(at.add(1), at, argc + 1);
                self.sp = self.sp.sub(1);
                self.store();
                return self.run_native(g, at, argc - 1);
            };
            let Some(l) = c.linked() else { return Leave };
            if argc == 0 || !l.plain || !self.may_enter(&l, at, &*at.add(2)) {
                return Leave;
            }
            self.note_call(f);
            std::ptr::copy(at.add(1), at, argc + 1);
            self.sp = self.sp.sub(1);
            self.enter(g, l, c.upper(), at, argc - 1)
        }
    }

    #[inline(always)]
    unsafe fn give_back(&mut self) -> Then {
        unsafe { self.end(true) }
    }

    #[inline(always)]
    unsafe fn give_nothing(&mut self) -> Then {
        unsafe { self.end(false) }
    }

    /// The function ends, with the value on top as its result or without one.
    #[inline(always)]
    unsafe fn end(&mut self, has_value: bool) -> Then {
        unsafe {
            let vm = self.vm();
            let n = vm.frames.len();
            let Some(frame) = vm.frames.last() else { return Leave };
            if frame.generator.is_some() {
                return Leave;
            }
            if frame.args.is_some() {
                return Go(if has_value { by_op::end_args_with } else { by_op::end_args });
            }
            let is_last = n <= vm.quick.stop + 1 || n < 2;
            let is_new = frame.new_target.is_some();
            // An object is the result, as of any other function.
            if is_new && !(has_value && !is_last && matches!(self.top(1), Value::Obj(_))) {
                if has_value {
                    return Go(by_op::end_new_with);
                }
                if is_last || self.code().code.kind == FunctionKind::DerivedConstructor {
                    return Go(by_op::end_new);
                }
            }
            if is_last {
                return Go(if has_value { by_op::finish_with } else { by_op::finish });
            }
            let caller = &vm.frames[n - 2];
            let Kind::Function(c) = vm.heap.kind(caller.function) else { return Leave };
            let (to, from) = (self.base.sub(2), self.sp.sub(1));
            if has_value {
                self.sp = from;
            }
            while self.sp > to {
                self.forget(1);
            }
            if has_value {
                Value::move_to(from, to);
            } else if is_new {
                // It is an object, and stays where it was until now.
                Value::move_to(to.add(1), to);
            } else {
                Value::Undefined.put(to);
            }
            self.sp = to.add(1);
            let (pc, code) = (caller.pc, caller.code);
            vm.base = caller.base;
            self.base = vm.stack.as_mut_ptr().add(vm.base);
            (self.linked, self.upper) = (&raw const *code, c.upper());
            // It has nothing that needs dropping.
            vm.frames.set_len(n - 1);
            // The call comes just before.
            self.ip = code.ops.add(pc);
            if pc > 0 {
                self.ip = self.ip.sub(1);
                self.seen(to);
                return self.without_pop();
            }
            Stay
        }
    }
}

impl Now {
    /// The list of the arguments is not needed any more.
    unsafe fn end_args(&mut self) -> Then {
        unsafe {
            self.vm().frames.last_mut().map(|f| f.args.take());
            self.end(false)
        }
    }

    unsafe fn end_args_with(&mut self) -> Then {
        unsafe {
            self.vm().frames.last_mut().map(|f| f.args.take());
            self.end(true)
        }
    }

    /// A constructor ends without a value: that is the new object.
    unsafe fn end_new(&mut self) -> Then {
        unsafe {
            let Some(frame) = self.vm().frames.last_mut() else { return Leave };
            let Some(this) = self.finished_this() else { return Leave };
            if self.is_at_end() {
                return Leave;
            }
            frame.new_target = None;
            self.copy(this);
            self.end(true)
        }
    }

    unsafe fn end_new_with(&mut self) -> Then {
        unsafe {
            let Some(frame) = self.vm().frames.last_mut() else { return Leave };
            if !matches!(self.top(1), Value::Obj(_)) {
                let is_derived = self.code().code.kind == FunctionKind::DerivedConstructor;
                let Some(this) = self.finished_this().filter(|_| !is_derived || self.top(1).is_undefined()) else {
                    return Leave;
                };
                self.forget(1);
                self.copy(this);
            }
            frame.new_target = None;
            self.end(true)
        }
    }

    /// Where the new object is, unless `super()` was not called.
    unsafe fn finished_this(&self) -> Option<*const Value> {
        unsafe {
            let code = &self.code().code;
            if code.kind != FunctionKind::DerivedConstructor {
                return Some(self.base.sub(1));
            }
            let this = match &*self.local(code.params) {
                Value::Cell(c) => self.vm().heap.cell(*c),
                v => v,
            };
            (!this.is_empty()).then_some(this)
        }
    }

    unsafe fn finish_with(&mut self) -> Then {
        unsafe {
            self.sp = self.sp.sub(1);
            self.finish_as(self.sp.read())
        }
    }

    unsafe fn finish(&mut self) -> Then {
        unsafe { self.finish_as(Value::Undefined) }
    }

    /// The function that was called first ends.
    unsafe fn finish_as(&mut self, v: Value) -> Then {
        unsafe {
            let vm = self.vm();
            while self.sp > self.base.sub(2) {
                self.forget(1);
            }
            self.store();
            vm.frames.pop();
            vm.back_to_caller();
            vm.quick.result = Some(v);
        }
        Done
    }
}

impl Vm {
    /// Does as many instructions as it can, from `self.pc` on. Returns in the
    /// function that `code` and `captures` belong to then, or with the result
    /// if only `stop` frames are left.
    pub(crate) fn quick(&mut self, code: &mut CodeRef, captures: &mut *const u32, stop: usize) -> Res<Option<Value>> {
        self.quick.stop = stop;
        self.set_quick_end();
        let start = self.stack.as_mut_ptr();
        // SAFETY: all of that is inside of the stack, or of the code.
        unsafe {
            let now = Now {
                vm: self,
                ip: code.ops.add(self.pc),
                sp: start.add(self.stack.len()),
                base: start.add(self.base),
                linked: &raw const **code,
                upper: *captures,
            };
            now.run(ALL[usize::from(now.ip.cast::<u8>().read())]);
            while cfg!(debug_assertions)
                && let Some(now) = self.quick.next.take()
            {
                now.run(ALL[usize::from(now.ip.cast::<u8>().read())]);
            }
        }
        if self.quick.result.is_some() {
            return Ok(self.quick.result.take());
        }
        if let Some((c, u)) = self.quick.left.take() {
            (*code, *captures) = (c, u);
        }
        self.quick.error.take().map_or(Ok(None), Err)
    }

    /// Notes how much room there is.
    #[inline(always)]
    fn set_quick_end(&mut self) {
        let room = self.stack.capacity().min(self.limits.stack).max(self.stack.len());
        self.quick.end = self.stack.as_ptr() as usize + room * size_of::<Value>();
    }

    /// Whether there is nothing else to do between two instructions, such as
    /// looking at the clock. If there is, that is not counted.
    #[inline(always)]
    pub(crate) fn may_go_on(&mut self) -> bool {
        if self.ticks & 63 == 63 || self.terminated || self.heap.is_nursery_full() {
            return false;
        }
        self.ticks = self.ticks.wrapping_add(1);
        true
    }
}
