//! Machine code for functions that run often.
//!
//! The interpreter counts how often functions and loops run, and notes what
//! types it sees. After a while the function is translated under the
//! assumption that this stays the same. Machine code works on the same stack
//! as the interpreter, so either can take over from the other at any
//! instruction.

mod build;
mod help;
mod layout;
mod memory;

use crate::code::Op;
use crate::object::Linked;
use crate::value::Value;
use crate::vm::Vm;
use build::{Plan, Target};
use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

/// Types that were seen at an instruction.
pub mod seen {
    use super::build::Ty;
    use crate::value::Value;

    pub const NUM: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const OBJ: u8 = 4;
    pub const TEXT: u8 = 8;
    pub const UNDEFINED: u8 = 16;
    pub const NULL: u8 = 32;
    /// Anything else. For operators: something that was no number.
    pub const OTHER: u8 = 64;
    /// Operators: a result that is no whole number of 32 bits.
    pub const WIDE: u8 = 128;
    /// Elements: from a typed array.
    pub const TYPED: u8 = 128;

    pub fn of(v: &Value) -> u8 {
        match v {
            Value::Num(_) => NUM,
            Value::Bool(_) => BOOL,
            Value::Obj(_) => OBJ,
            Value::Str(_) => TEXT,
            Value::Undefined => UNDEFINED,
            Value::Null => NULL,
            _ => OTHER,
        }
    }

    /// The type, if there was only one.
    pub fn one(seen: u8) -> Option<Ty> {
        match seen & !TYPED {
            NUM => Some(Ty::Num),
            BOOL => Some(Ty::Bool),
            OBJ => Some(Ty::Obj),
            UNDEFINED => Some(Ty::Undefined),
            NULL => Some(Ty::Null),
            _ => None,
        }
    }
}

type Entry = unsafe extern "C" fn(*mut Vm, usize, usize, *const u32) -> i64;

pub struct Machine {
    code: memory::Code,
    /// Instructions where it may be entered.
    entries: Vec<usize>,
    /// Shapes of objects it knows by number, which must stay the same.
    pub shapes: Vec<u32>,
    /// Values on the stack at most.
    room: usize,
}

/// What is known about a function of this page.
#[derive(Default)]
pub struct Heat {
    count: Cell<u32>,
    seen: OnceCell<Box<[Cell<u8>]>>,
    pub machine: RefCell<Option<Rc<Machine>>>,
    /// How often it was translated, and how often a guess was wrong since.
    tries: Cell<u8>,
    wrong: Cell<u32>,
}

const MAX_TRIES: u8 = 8;
const MAX_WRONG: u32 = 12;
/// Longer pieces take too long to translate.
const MAX_OPS: usize = 6000;

impl Heat {
    #[inline]
    pub fn note(&self, pc: usize, bits: u8) {
        if let Some(s) = self.seen.get()
            && let Some(c) = s.get(pc)
        {
            c.set(c.get() | bits);
        }
    }

    /// Whether machine code, or more notes, might be worth it now.
    #[inline]
    pub fn beat(&self, hot: u32) -> bool {
        let n = self.count.get();
        self.count.set(n.saturating_add(1));
        n >= hot / 10
    }

    pub fn memory(&self) -> usize {
        self.seen.get().map_or(0, |s| s.len()) + self.machine.borrow().as_ref().map_or(0, |m| m.code.size())
    }
}

fn isa() -> Option<&'static OwnedTargetIsa> {
    static ISA: OnceLock<Option<OwnedTargetIsa>> = OnceLock::new();
    ISA.get_or_init(|| {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").ok()?;
        flags.set("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }).ok()?;
        flags.set("enable_probestack", "false").ok()?;
        flags.set("unwind_info", "false").ok()?;
        cranelift_native::builder().ok()?.finish(settings::Flags::new(flags)).ok()
    })
    .as_ref()
}

/// Translates a function, or only the loop around `pc` of a very long one.
fn translate(vm: &Vm, linked: &Linked, pc: usize) -> Option<Machine> {
    let code = &linked.code;
    let n = code.ops.len();
    let (entry, range) = if pc == 0 || n <= MAX_OPS / 2 && pc != 0 && code.kind_is_function() {
        (0, (0, n))
    } else {
        let end = code.ops.iter().rposition(|o| matches!(o, Op::Loop(t) if *t as usize == pc))?;
        (pc, (pc, end + 1))
    };
    if range.1 - range.0 > MAX_OPS {
        return None;
    }
    let t = Target { isa: &**isa()?, layout: layout::layout()? };
    let locals = code.locals as usize;
    let base = vm.base();
    let values: Vec<Value> = if entry == 0 {
        // Variables are still empty at the beginning.
        let given = |i: usize| i < code.params as usize || code.rest == Some(i as u32);
        (0..locals).map(|i| if given(i) { vm.stack[base + i].clone() } else { Value::Undefined }).collect()
    } else {
        vm.stack[base..].to_vec()
    };
    let shape = build::shape_of(&values, locals, entry != 0);
    let plan = Plan { entry, entry_shape: shape, range };
    let notes = linked.heat.seen.get();
    let seen = |pc: usize| notes.map_or(0, |s| s[pc].get());
    let made = build::build(&t, vm, linked, &plan, &seen);
    let (f, entries, shapes) = match made {
        Ok(m) => m,
        Err(e) => {
            if std::env::var_os("FASTSHARK_JIT_LOG").is_some() {
                eprintln!("jit: {}: {e}", code.name);
            }
            return None;
        }
    };
    let mut ctx = Context::for_function(f);
    let compiled = match ctx.compile(t.isa, &mut ControlPlane::default()) {
        Ok(c) => c,
        Err(e) => {
            debug_assert!(false, "{:?}", e.inner);
            return None;
        }
    };
    if !compiled.buffer.relocs().is_empty() {
        return None;
    }
    let bytes = compiled.code_buffer();
    if std::env::var_os("FASTSHARK_JIT_LOG").is_some() {
        eprintln!("jit: {} at {entry}: {} instructions, {} bytes", code.name, range.1 - range.0, bytes.len());
    }
    let memory = memory::Code::new(bytes)?;
    Some(Machine { code: memory, entries, shapes, room: locals + code.height as usize + 8 })
}

/// How machine code was left.
pub enum Left {
    /// It was not entered at all.
    Refused,
    GoOn,
    Error(Value),
}

impl Vm {
    /// Runs machine code for the current function from `pc`, if there is any,
    /// or if it is time to make some.
    pub(crate) fn run_machine(&mut self, linked: &Rc<Linked>, pc: usize) -> Left {
        let heat = &linked.heat;
        let machine = heat.machine.borrow().clone();
        let machine = match machine {
            Some(m) => m,
            None => {
                if heat.tries.get() >= MAX_TRIES {
                    return Left::Refused;
                }
                heat.seen.get_or_init(|| vec![Cell::new(0); linked.code.ops.len()].into());
                if heat.count.get() < self.limits.hot {
                    return Left::Refused;
                }
                heat.tries.set(heat.tries.get() + 1);
                heat.wrong.set(0);
                // Next time after more notes.
                heat.count.set(self.limits.hot / 10);
                let Some(m) = translate(self, linked, pc) else {
                    heat.tries.set(MAX_TRIES);
                    return Left::Refused;
                };
                let m = Rc::new(m);
                *heat.machine.borrow_mut() = Some(m.clone());
                m
            }
        };
        let Some(entry) = machine.entries.iter().position(|e| *e == pc) else { return Left::Refused };
        self.stack.reserve(machine.room);
        self.budget = 4096;
        let captures = self.captures_ptr();
        // SAFETY: made by `translate`, which keeps to the layout of this very
        // program. `machine` stays alive until it returns.
        let code = unsafe {
            let f: Entry = std::mem::transmute(machine.code.start());
            f(std::ptr::from_mut(self), self.base() * 16, entry, captures)
        };
        match code {
            build::ERROR => Left::Error(self.machine_error.take().unwrap_or_default()),
            build::REFUSED => {
                self.guessed_wrong(linked);
                Left::Refused
            }
            build::WRONG => {
                let pc = self.pc();
                let sums = matches!(
                    linked.code.ops.get(pc),
                    Some(Op::Add | Op::Sub | Op::Mul | Op::Rem | Op::Step(_) | Op::StepUp(_) | Op::StepDown(_))
                );
                if sums {
                    heat.note(pc, seen::WIDE);
                }
                self.guessed_wrong(linked);
                Left::GoOn
            }
            _ => Left::GoOn,
        }
    }

    fn guessed_wrong(&mut self, linked: &Linked) {
        let heat = &linked.heat;
        heat.wrong.set(heat.wrong.get() + 1);
        if heat.wrong.get() > MAX_WRONG {
            *heat.machine.borrow_mut() = None;
        }
    }
}
