//! The part of the interpreter that does the usual instructions.
//!
//! Where the next instruction is and where the stack ends stays in registers
//! here. Whatever is not usual is left to `Vm::execute`, with everything as it
//! was before the instruction. So nothing can fail here but built-in functions,
//! and nothing else frees objects.

use crate::code::Op;
use crate::convert::to_int32;
use crate::jit::seen;
use crate::object::{CodeRef, Kind, Res};
use crate::value::{CellId, Value};
use crate::vm::{Frame, Vm};

/// Whether a condition is met, for all but a few kinds.
#[inline(always)]
fn quick_truth(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Undefined | Value::Null => false,
        Value::Obj(_) => true,
        v => v.truthy(),
    }
}

/// `===` where that is not `document.all`.
#[inline(always)]
fn quick_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Obj(a), Value::Obj(b)) => a == b,
        (Value::Num(x), Value::Num(y)) if x == y => true,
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
        (Num(a), Num(b)) if a == b => Some(true),
        (Num(_), Num(_)) | (Obj(_), Obj(_)) | (Str(_), Str(_)) | (Bool(_), Bool(_)) => Some(a.strict_eq(b)),
        _ => None,
    }
}

impl Vm {
    /// Does as many instructions as it can, from `self.pc` on. Returns in the
    /// function that `linked` and `upper` belong to then.
    #[allow(clippy::cognitive_complexity, unused_unsafe)]
    pub(crate) fn quick(&mut self, code: &mut CodeRef, captures: &mut *const u32, stop: usize) -> Res<()> {
        let (mut linked, mut upper) = (*code, *captures);
        let mut ops = linked.ops;
        let room = self.stack.capacity().min(self.limits.stack);
        // SAFETY for all that follows: the compiler gives every variable a
        // place in the frame, every jump an instruction to go to, and takes
        // no more values from the stack than there are; `execute` and machine
        // code rely on the same. Between `start` and `sp` are values, and
        // nothing is written at `end` or above. The stack only moves while a
        // built-in function runs.
        let mut start = self.stack.as_mut_ptr();
        let mut ip = unsafe { ops.add(self.pc) };
        let mut sp = unsafe { start.add(self.stack.len()) };
        let mut end = unsafe { start.add(room.max(self.stack.len())) };
        let mut base = unsafe { start.add(self.base) };

        macro_rules! pc {
            () => {
                unsafe { ip.offset_from(ops) as usize }
            };
        }
        // Everybody else looks for it here.
        macro_rules! store {
            () => {
                unsafe { self.stack.set_len(sp.offset_from(start) as usize) }
            };
        }
        macro_rules! seen {
            ($at:expr) => {
                if linked.is_warm.get() {
                    linked.heat.note(pc!(), seen::of(unsafe { &*$at }));
                }
            };
        }
        macro_rules! put {
            ($v:expr) => {{
                if sp == end {
                    break;
                }
                unsafe {
                    $v.put(sp);
                    sp = sp.add(1);
                }
            }};
        }
        macro_rules! copy {
            ($from:expr) => {{
                let from: *const Value = unsafe { $from };
                if sp == end {
                    break;
                }
                unsafe {
                    Value::copy_to(from, sp);
                    sp = sp.add(1);
                }
            }};
        }
        // The value `$n` below the top; 1 is the top itself.
        macro_rules! top {
            ($n:expr) => {
                unsafe { &*sp.sub($n) }
            };
        }
        macro_rules! forget {
            ($n:expr) => {
                for _ in 0..$n {
                    unsafe {
                        sp = sp.sub(1);
                        if (*sp).owns() {
                            sp.drop_in_place();
                        }
                    }
                }
            };
        }
        macro_rules! jump {
            ($t:expr) => {{
                ip = unsafe { ops.add($t as usize) };
                continue;
            }};
        }
        macro_rules! upper {
            ($i:expr) => {
                unsafe { CellId(*upper.add($i as usize)) }
            };
        }
        macro_rules! cell {
            ($i:expr) => {
                match unsafe { &*base.add($i as usize) } {
                    Value::Cell(c) => *c,
                    _ => break,
                }
            };
        }
        // The top becomes the value of a variable that others know as well.
        macro_rules! set_cell {
            ($c:expr) => {{
                let c = $c;
                unsafe {
                    sp = sp.sub(1);
                    self.heap.set_cell(c, sp.read());
                }
            }};
        }
        macro_rules! numbers {
            ($a:ident, $b:ident, $v:expr) => {{
                let (Value::Num($a), Value::Num($b)) = (top!(2), top!(1)) else { break };
                let v = $v;
                unsafe {
                    sp = sp.sub(1);
                    v.put(sp.sub(1));
                }
            }};
        }
        macro_rules! unless {
            ($a:ident, $b:ident, $t:expr, $yes:expr) => {{
                let (Value::Num($a), Value::Num($b)) = (top!(2), top!(1)) else { break };
                let yes = $yes;
                sp = unsafe { sp.sub(2) };
                if !yes {
                    jump!($t);
                }
            }};
        }

        // Whether a function can run without anything special.
        macro_rules! may_enter {
            ($l:ident, $at:expr, $this:expr) => {
                $l.plain
                    && $l.realm == self.realm
                    && unsafe { end.offset_from($at) } > $l.locals as isize + 256
                    && self.frames.len() + 1 < self.limits.frames
                    && !($l.loose && !matches!($this, Value::Obj(_) | Value::Undefined | Value::Null))
                    && self.may_go_on()
                    && $l.beat_quietly()
            };
        }
        // Goes on with a function that is on the stack at `$at`.
        macro_rules! enter {
            ($f:expr, $l:ident, $first:ident, $at:ident, $argc:expr) => {{
                let this = unsafe { &mut *$at.add(1) };
                if $l.loose && !matches!(this, Value::Obj(_)) {
                    unsafe { Value::Obj(self.global).put(this) };
                }
                forget!(($argc as usize).saturating_sub($l.params as usize));
                base = unsafe { $at.add(2) };
                let top = unsafe { base.add($l.locals as usize) };
                while sp < top {
                    unsafe {
                        Value::Undefined.put(sp);
                        sp = sp.add(1);
                    }
                }
                let pc = pc!() + 1;
                if let Some(caller) = self.frames.last_mut() {
                    caller.pc = pc;
                }
                self.base = unsafe { base.offset_from(start) as usize };
                self.frames.push(Frame {
                    code: $l,
                    function: $f,
                    pc: 0,
                    base: self.base,
                    new_target: None,
                    args: None,
                    generator: None,
                });
                (linked, upper, ops) = ($l, $first, $l.ops);
                jump!(0);
            }};
        }
        // The function behind a property of `$o` runs as if it was called.
        // `$n` values make room for the result.
        macro_rules! ask {
            ($i:expr, $o:expr, $n:expr) => {{
                let o: &Value = $o;
                let Some(g) = self.getter_at(&linked, $i, o) else { break };
                let Kind::Function(c) = self.heap.kind(g) else { break };
                let Some(l) = c.linked() else { break };
                let first = c.captures.as_ptr().cast();
                let at = unsafe { sp.sub($n) };
                if !may_enter!(l, at, o) {
                    break;
                }
                let Value::Obj(o) = *o else { break };
                // What makes room is an object, if anything.
                unsafe {
                    Value::Obj(g).put(at);
                    Value::Obj(o).put(at.add(1));
                    sp = at.add(2);
                }
                enter!(g, l, first, at, 0usize);
            }};
        }

        loop {
            debug_assert!(pc!() < linked.code.ops.len());
            match unsafe { *ip } {
                Op::GetLocal(i) => copy!(base.add(i as usize)),
                Op::Int(i) => put!(Value::Num(f64::from(i))),
                Op::GetUp(i) => {
                    copy!(self.heap.cell(upper!(i)));
                    seen!(sp.sub(1));
                }
                Op::GetUpCheck(i) => {
                    let from = self.heap.cell(upper!(i));
                    if from.is_empty() {
                        break;
                    }
                    copy!(from);
                    seen!(sp.sub(1));
                }
                Op::GetCell(i) => {
                    copy!(self.heap.cell(cell!(i)));
                    seen!(sp.sub(1));
                }
                Op::GetCellCheck(i) => {
                    let from = self.heap.cell(cell!(i));
                    if from.is_empty() {
                        break;
                    }
                    copy!(from);
                    seen!(sp.sub(1));
                }
                Op::SetLocal(i) => unsafe {
                    sp = sp.sub(1);
                    let to = base.add(i as usize);
                    if (*to).owns() || (*sp).owns() {
                        *to = sp.read();
                    } else {
                        Value::move_to(sp, to);
                    }
                },
                Op::SetUp(i) => set_cell!(upper!(i)),
                Op::SetCell(i) => set_cell!(cell!(i)),
                Op::GetLocalCheck(i) => {
                    let from = unsafe { base.add(i as usize) };
                    if unsafe { &*from }.is_empty() {
                        break;
                    }
                    copy!(from);
                }
                Op::GetLocals(a, b) => {
                    if unsafe { end.offset_from(sp) } < 2 {
                        break;
                    }
                    copy!(base.add(a as usize));
                    copy!(base.add(b as usize));
                }
                Op::Const(i) => copy!(&raw const linked.consts[i as usize]),
                Op::Undefined => put!(Value::Undefined),
                Op::Null => put!(Value::Null),
                Op::True => put!(Value::Bool(true)),
                Op::False => put!(Value::Bool(false)),
                Op::Pop => forget!(1),
                Op::Dup => copy!(sp.sub(1)),
                Op::Nip => unsafe {
                    sp = sp.sub(1);
                    let to = sp.sub(1);
                    if (*to).owns() {
                        to.drop_in_place();
                    }
                    Value::move_to(sp, to);
                },
                Op::Swap => unsafe { sp.sub(1).swap(sp.sub(2)) },
                Op::Declare(i) => unsafe {
                    let to = base.add(i as usize);
                    if (*to).owns() {
                        to.drop_in_place();
                    }
                    to.write(Value::Empty);
                },
                Op::Special(s) => {
                    store!();
                    put!(self.special(s));
                }
                Op::Closure(i) => {
                    store!();
                    put!(Value::Obj(self.make_closure(&linked, i)));
                }
                Op::Prologue => {
                    if linked.prepares {
                        store!();
                        self.prologue(&linked.code);
                    }
                }

                Op::Jump(t) => jump!(t),
                Op::Loop(t) => {
                    if !self.may_go_on() || !linked.beat_quietly() {
                        break;
                    }
                    jump!(t);
                }
                Op::JumpIfFalse(t) => {
                    let yes = quick_truth(top!(1));
                    forget!(1);
                    if !yes {
                        jump!(t);
                    }
                }
                Op::JumpIfTrue(t) => {
                    let yes = quick_truth(top!(1));
                    forget!(1);
                    if yes {
                        jump!(t);
                    }
                }
                Op::AndJump(t) => {
                    if !quick_truth(top!(1)) {
                        jump!(t);
                    }
                    forget!(1);
                }
                Op::OrJump(t) => {
                    if quick_truth(top!(1)) {
                        jump!(t);
                    }
                    forget!(1);
                }
                Op::NullishJump(t) => {
                    if !top!(1).is_nullish() {
                        jump!(t);
                    }
                    forget!(1);
                }
                Op::JumpIfDefined(t) => {
                    if !top!(1).is_undefined() {
                        jump!(t);
                    }
                    forget!(1);
                }
                Op::UnlessLt(t) => unless!(a, b, t, a < b),
                Op::UnlessLe(t) => unless!(a, b, t, a <= b),
                Op::UnlessGt(t) => unless!(a, b, t, a > b),
                Op::UnlessGe(t) => unless!(a, b, t, a >= b),
                Op::UnlessEq(t) => {
                    let yes = quick_same(top!(2), top!(1));
                    forget!(2);
                    if !yes {
                        jump!(t);
                    }
                }
                Op::UnlessNe(t) => {
                    let yes = quick_same(top!(2), top!(1));
                    forget!(2);
                    if yes {
                        jump!(t);
                    }
                }

                Op::StrictEq => {
                    let yes = quick_same(top!(2), top!(1));
                    forget!(2);
                    put!(Value::Bool(yes));
                }
                Op::StrictNe => {
                    let yes = quick_same(top!(2), top!(1));
                    forget!(2);
                    put!(Value::Bool(!yes));
                }
                Op::Eq => {
                    let Some(yes) = quick_equal(top!(2), top!(1)) else { break };
                    forget!(2);
                    put!(Value::Bool(yes));
                }
                Op::Ne => {
                    let Some(yes) = quick_equal(top!(2), top!(1)) else { break };
                    forget!(2);
                    put!(Value::Bool(!yes));
                }
                Op::Not => {
                    let yes = quick_truth(top!(1));
                    forget!(1);
                    put!(Value::Bool(!yes));
                }
                Op::Add => numbers!(a, b, Value::Num(a + b)),
                Op::Sub => numbers!(a, b, Value::Num(a - b)),
                Op::Mul => numbers!(a, b, Value::Num(a * b)),
                Op::Lt => numbers!(a, b, Value::Bool(a < b)),
                Op::Le => numbers!(a, b, Value::Bool(a <= b)),
                Op::Gt => numbers!(a, b, Value::Bool(a > b)),
                Op::Ge => numbers!(a, b, Value::Bool(a >= b)),
                Op::Div => numbers!(a, b, Value::Num(a / b)),
                Op::BitAnd => numbers!(a, b, Value::Num(f64::from(to_int32(*a) & to_int32(*b)))),
                Op::BitOr => numbers!(a, b, Value::Num(f64::from(to_int32(*a) | to_int32(*b)))),
                Op::BitXor => numbers!(a, b, Value::Num(f64::from(to_int32(*a) ^ to_int32(*b)))),
                Op::Shl => numbers!(a, b, Value::Num(f64::from(to_int32(*a) << (to_int32(*b) & 31)))),
                Op::Shr => numbers!(a, b, Value::Num(f64::from(to_int32(*a) >> (to_int32(*b) & 31)))),
                Op::UShr => numbers!(a, b, Value::Num(f64::from(to_int32(*a) as u32 >> (to_int32(*b) & 31)))),
                Op::BitNot => {
                    let Value::Num(n) = (unsafe { &mut *sp.sub(1) }) else { break };
                    *n = f64::from(!to_int32(*n));
                }
                Op::StepUp(i) => {
                    let Value::Num(n) = (unsafe { &mut *base.add(i as usize) }) else { break };
                    *n += 1.0;
                }
                Op::StepDown(i) => {
                    let Value::Num(n) = (unsafe { &mut *base.add(i as usize) }) else { break };
                    *n -= 1.0;
                }
                Op::Typeof => {
                    let v = self.type_name(top!(1));
                    forget!(1);
                    put!(v);
                }
                Op::Instanceof => {
                    let Some(yes) = self.quick_instance_of(top!(2), top!(1)) else { break };
                    forget!(2);
                    put!(Value::Bool(yes));
                }
                Op::ToNumeric => {
                    let Value::Num(_) = top!(1) else { break };
                }
                Op::Step(d) => {
                    let Value::Num(n) = (unsafe { &mut *sp.sub(1) }) else { break };
                    *n += f64::from(d);
                }

                Op::GetGlobal(i) => {
                    let from = self.global_at(&linked, i);
                    if from.is_null() {
                        break;
                    }
                    copy!(from);
                    seen!(sp.sub(1));
                }
                Op::GetProp(i) => {
                    let from = self.cached_at(&linked, i, top!(1));
                    if from.is_null() {
                        let Some(v) = self.look_up(&linked, i, top!(1)) else { ask!(i, top!(1), 1) };
                        if let Value::Str(_) = top!(1) {
                            linked.heat.note(pc!(), seen::TYPED);
                        }
                        forget!(1);
                        put!(v);
                    } else {
                        // Only objects are found there, which need no dropping.
                        unsafe { Value::copy_to(from, sp.sub(1)) };
                    }
                    seen!(sp.sub(1));
                }
                Op::GetLocalProp(a, i) => {
                    let (i, o) = (u32::from(i), unsafe { &*base.add(a as usize) });
                    let from = self.cached_at(&linked, i, o);
                    if from.is_null() {
                        let Some(v) = self.look_up(&linked, i, o) else { ask!(i, o, 0) };
                        if let Value::Str(_) = o {
                            linked.heat.note(pc!(), seen::TYPED);
                        }
                        put!(v);
                    } else {
                        copy!(from);
                    }
                    seen!(sp.sub(1));
                }
                Op::GetThisProp(i) => {
                    let o = unsafe { &*base.sub(1) };
                    let from = self.cached_at(&linked, i, o);
                    if from.is_null() {
                        let Some(v) = self.look_up(&linked, i, o) else { ask!(i, o, 0) };
                        put!(v);
                    } else {
                        copy!(from);
                    }
                    seen!(sp.sub(1));
                }
                Op::GetMethod(i) => {
                    let from = self.cached_at(&linked, i, top!(1));
                    if from.is_null() {
                        if sp == end {
                            break;
                        }
                        let Some(f) = self.look_up(&linked, i, top!(1)) else { break };
                        if let Value::Str(_) = top!(1) {
                            linked.heat.note(pc!(), seen::TYPED);
                        }
                        unsafe {
                            sp.write(sp.sub(1).replace(f));
                            sp = sp.add(1);
                        }
                    } else {
                        let Value::Obj(o) = top!(1) else { break };
                        let o = *o;
                        put!(Value::Obj(o));
                        unsafe { Value::copy_to(from, sp.sub(2)) };
                    }
                    seen!(sp.sub(2));
                }
                Op::SetProp(i) => {
                    store!();
                    if !self.set_cached(&linked, i, self.stack.len()) {
                        break;
                    }
                    unsafe {
                        // Below it is an object.
                        sp = sp.sub(1);
                        Value::move_to(sp, sp.sub(1));
                    }
                }
                Op::GetIndex => {
                    let (o, Value::Num(key)) = (top!(2), top!(1)) else { break };
                    if let Value::Obj(o) = o
                        && let Kind::Array(items) = self.heap.kind(*o)
                        && let Some(v) = items.get(*key as usize)
                        && *key as usize as f64 == *key
                        && !v.is_empty()
                    {
                        unsafe {
                            Value::copy_to(v, sp.sub(2));
                            sp = sp.sub(1);
                        }
                    } else {
                        let Some(v) = self.element(o, top!(1)) else { break };
                        if let Value::Obj(o) = o
                            && let Kind::Typed(t) = self.heap.kind(*o)
                        {
                            linked.heat.note_element(pc!(), t.element);
                        }
                        forget!(2);
                        put!(v);
                    }
                    seen!(sp.sub(1));
                }
                Op::SetIndex => {
                    if let Value::Obj(o) = top!(3)
                        && linked.is_warm.get()
                        && let Kind::Typed(t) = self.heap.kind(*o)
                    {
                        linked.heat.note_element(pc!(), t.element);
                    }
                    store!();
                    if !self.set_element(self.stack.len()) {
                        break;
                    }
                    unsafe {
                        // Below it are an object and a number.
                        sp = sp.sub(2);
                        Value::move_to(sp.add(1), sp.sub(1));
                    }
                }

                Op::Call(argc) => {
                    let mut argc = argc as usize;
                    let at = unsafe { sp.sub(argc + 2) };
                    let Value::Obj(f) = (unsafe { &*at }) else { break };
                    let mut f = *f;
                    let mut kind = self.heap.kind(f);
                    let mut is_call = false;
                    if let Kind::Native(n) = kind {
                        if n.realm != self.realm || self.nested > self.limits.native {
                            break;
                        }
                        is_call = std::ptr::fn_addr_eq(n.f, crate::builtins::function::CALL);
                        if !is_call {
                            let is_apply = std::ptr::fn_addr_eq(n.f, crate::builtins::function::APPLY);
                            let n = unsafe { at.offset_from(start) as usize };
                            store!();
                            if is_apply || self.realms.len() > 1 && self.abroad(n, argc).is_some() {
                                break;
                            }
                            if linked.is_warm.get() && linked.heat.note_call(pc!(), f, &self.heap) {
                                self.heap.keep(f);
                            }
                            self.pc = pc!() + 1;
                            let r = self.run_built_in(f, n, argc, None);
                            // It may need a bigger stack.
                            start = self.stack.as_mut_ptr();
                            let room = self.stack.capacity().min(self.limits.stack);
                            end = unsafe { start.add(room.max(self.stack.len())) };
                            base = unsafe { start.add(self.base) };
                            sp = unsafe { start.add(self.stack.len()) };
                            let v = r?;
                            put!(v);
                            seen!(sp.sub(1));
                            ip = unsafe { ip.add(1) };
                            continue;
                        }
                        // `g.call(…)`: what `g` needs is one place further up.
                        let Value::Obj(g) = (unsafe { &*at.add(1) }) else { break };
                        if argc == 0 {
                            break;
                        }
                        kind = self.heap.kind(*g);
                        if !matches!(kind, Kind::Function(_)) {
                            break;
                        }
                        f = *g;
                    }
                    let Kind::Function(c) = kind else { break };
                    let Some(l) = c.linked() else { break };
                    let first = c.captures.as_ptr().cast();
                    if !may_enter!(l, at, unsafe { &*at.add(1 + usize::from(is_call)) }) {
                        break;
                    }
                    if linked.is_warm.get() {
                        let Value::Obj(f) = (unsafe { &*at }) else { break };
                        if linked.heat.note_call(pc!(), *f, &self.heap) {
                            self.heap.keep(*f);
                        }
                    }
                    if is_call {
                        unsafe {
                            std::ptr::copy(at.add(1), at, argc + 1);
                            sp = sp.sub(1);
                        }
                        argc -= 1;
                    }
                    enter!(f, l, first, at, argc);
                }
                Op::Return | Op::ReturnUndefined => {
                    let n = self.frames.len();
                    if n <= stop + 1 || n < 2 {
                        break;
                    }
                    let (frame, caller) = (&self.frames[n - 1], &self.frames[n - 2]);
                    if frame.new_target.is_some() || frame.generator.is_some() || frame.args.is_some() {
                        break;
                    }
                    let (code, pc, below, f) = (caller.code, caller.pc, caller.base, caller.function);
                    let Kind::Function(c) = self.heap.kind(f) else { break };
                    let first = c.captures.as_ptr().cast();
                    let v = if matches!(unsafe { *ip }, Op::Return) {
                        unsafe {
                            sp = sp.sub(1);
                            sp.read()
                        }
                    } else {
                        Value::Undefined
                    };
                    let to = unsafe { base.sub(2) };
                    while sp > to {
                        forget!(1);
                    }
                    self.frames.pop();
                    unsafe {
                        sp.write(v);
                        sp = sp.add(1);
                        base = start.add(below);
                    }
                    self.base = below;
                    (linked, upper, ops) = (code, first, code.ops);
                    // The call comes just before.
                    ip = unsafe { ops.add(pc - usize::from(pc > 0)) };
                    if pc == 0 {
                        continue;
                    }
                    seen!(sp.sub(1));
                }
                _ => break,
            }
            ip = unsafe { ip.add(1) };
        }
        self.pc = pc!();
        store!();
        (*code, *captures) = (linked, upper);
        Ok(())
    }

    /// Whether there is nothing else to do between two instructions, such as
    /// looking at the clock. If there is, that is not counted.
    #[inline(always)]
    fn may_go_on(&mut self) -> bool {
        if self.ticks & 63 == 63 || self.terminated || self.heap.is_nursery_full() {
            return false;
        }
        self.ticks = self.ticks.wrapping_add(1);
        true
    }
}
