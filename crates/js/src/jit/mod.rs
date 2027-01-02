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

pub(crate) use layout::words;
pub(crate) use memory::seal;

use crate::code::Op;
use crate::heap::{Heap, Marker};
use crate::object::{Kind, Linked, Res};
use crate::value::{Obj, Value};
use crate::vm::Vm;
use build::{Plan, Target};
use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::Function;
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock, mpsc};

/// Built-in functions that machine code does itself.
#[derive(Clone, Copy, Debug)]
pub enum Known {
    Floor,
    Ceil,
    Trunc,
    Round,
    Abs,
    Sqrt,
    Min,
    Max,
    Imul,
    /// Any other function from a number to a number.
    Of(fn(f64) -> f64),
    CharCode,
    Push,
    /// The getter of the length of typed arrays.
    TypedLen,
    /// `next` of the iterators of lists, maps and texts.
    IterNext,
    GeneratorNext,
    MatchNext,
    HelperNext,
}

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
    /// Elements: from a typed array. Properties: of a text.
    pub const TYPED: u8 = 128;

    #[inline]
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
    pins: Pins,
    /// Values on the stack at most.
    room: usize,
}

/// What machine code knows by number. It must stay, as numbers are used
/// again.
#[derive(Default)]
pub struct Pins {
    shapes: Vec<u32>,
    objects: Vec<Obj>,
}

impl Pins {
    fn trace(&self, m: &mut Marker) {
        m.shapes(&self.shapes);
        self.objects.iter().for_each(|o| m.object(*o));
    }
}

impl Machine {
    pub fn trace(&self, m: &mut Marker) {
        self.pins.trace(m);
    }
}

/// What is known about a function of this page.
#[derive(Default)]
pub struct Heat {
    seen: OnceCell<Box<[Cell<u8>]>>,
    pub machine: RefCell<Option<Rc<Machine>>>,
    draft: RefCell<Option<Box<Draft>>>,
    /// How often it was translated, and how often a guess was wrong since.
    tries: Cell<u8>,
    wrong: Cell<u32>,
    /// Rounds of loops that the machine code has no entry for.
    missed: Cell<u32>,
    /// Properties that were not where the machine code expected them.
    misses: Cell<u32>,
    /// How often it had to leave a loop for something unexpected.
    bumps: Cell<u32>,
    /// Where the machine code starts, if it can be entered at the beginning.
    pub entry: Cell<usize>,
    /// Bytes it needs on the stack.
    pub room: Cell<usize>,
    /// Which function was called where: 0 for none yet, `MANY` for several.
    calls: OnceCell<Box<[Cell<u32>]>>,
    /// The last collection that has been here.
    pub traced: Cell<u32>,
}

pub const MANY: u32 = u32::MAX;
const SYMBOL: u32 = u32::MAX - 1;

const MAX_TRIES: u8 = 12;
/// With less than this, as in tests, nothing goes to another thread.
const AT_ONCE: u32 = 100;
const MAX_WRONG: u32 = 12;
const MAX_BUMPS: u32 = 40;
const MAX_MISSES: u32 = 3000;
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

    pub fn trace(&self, m: &mut Marker) {
        self.machine.borrow().iter().for_each(|x| x.trace(m));
        self.draft.borrow().iter().for_each(|x| x.pins.trace(m));
    }

    /// `o[key]` with a symbol as the key.
    pub fn note_symbol(&self, pc: usize) {
        if let Some(c) = self.calls.get().and_then(|c| c.get(pc)) {
            c.set(if c.get() == 0 || c.get() == SYMBOL { SYMBOL } else { MANY });
        }
    }

    pub(super) fn is_symbol(&self, pc: usize) -> bool {
        self.calls.get().and_then(|c| c.get(pc)).is_some_and(|c| c.get() == SYMBOL)
    }

    /// Remembers which function was called.
    #[inline]
    /// Notes who is called there. Whether that is new and has to stay, so that
    /// others can be compared with it.
    pub fn note_call(&self, pc: usize, f: Obj, heap: &Heap) -> bool {
        let Some(c) = self.calls.get().and_then(|c| c.get(pc)) else { return false };
        if c.get() == f.0 || c.get() == MANY {
            return false;
        }
        let old = Obj(c.get());
        let is_first = c.get() == 0 || !heap.is_live(old);
        if !is_first && same_code(heap, old, f) {
            return false;
        }
        c.set(if is_first { f.0 } else { MANY });
        is_first
    }

    pub(super) fn callee(&self, pc: usize) -> Option<Obj> {
        let c = self.calls.get()?.get(pc)?.get();
        (c != 0 && c != MANY).then_some(Obj(c))
    }

    /// Remembers the type of the elements of a typed array.
    pub fn note_element(&self, pc: usize, e: crate::object::Element) {
        self.note(pc, seen::TYPED);
        if let Some(c) = self.calls.get().and_then(|c| c.get(pc)) {
            let e = e as u32 + 1;
            c.set(if c.get() == 0 || c.get() == e { e } else { MANY });
        }
    }

    pub(super) fn element(&self, pc: usize) -> Option<crate::object::Element> {
        let n = self.calls.get()?.get(pc)?.get();
        crate::object::Element::ALL.get(n.checked_sub(1)? as usize).copied()
    }

    pub fn is_ready(&self) -> bool {
        self.machine.borrow().is_some()
    }

    pub fn memory(&self) -> usize {
        self.seen.get().map_or(0, |s| s.len()) + self.machine.borrow().as_ref().map_or(0, |m| m.code.size())
    }
}

impl Linked {
    /// Whether `this` can stay as it is, or becomes the global object.
    #[inline(always)]
    pub(crate) fn suits(&self, this: &Value) -> bool {
        !self.loose || matches!(this, Value::Obj(_) | Value::Undefined | Value::Null)
    }

    /// Whether machine code, or more notes, might be worth it now.
    #[inline]
    pub fn beat(&self) -> bool {
        let n = self.count.get();
        self.count.set(n.saturating_add(1));
        n >= self.next.get()
    }

    /// The same, but only counts if nothing has to be done.
    #[inline(always)]
    pub fn beat_quietly(&self) -> bool {
        let n = self.count.get();
        if n >= self.next.get() {
            return false;
        }
        self.count.set(n + 1);
        true
    }

    /// Takes the machine code away. It may still be running.
    #[must_use]
    fn forget_machine(&self) -> Option<Rc<Machine>> {
        self.next.set(0);
        self.heat.entry.set(0);
        self.is_ready.set(false);
        self.heat.machine.borrow_mut().take()
    }
}

/// Two functions made at the same place in the source.
fn same_code(heap: &Heap, a: Obj, b: Obj) -> bool {
    match (heap.kind(a), heap.kind(b)) {
        (Kind::Function(a), Kind::Function(b)) => a.unlinked().is(&b.unlinked()),
        _ => false,
    }
}

/// Whether there can be machine code at all in this process.
pub fn works() -> bool {
    isa().is_some() && layout::layout().is_some_and(|l| l.flat.is_some()) && memory::Code::new(&[0; 16]).is_some()
}

/// Whether to tell what is translated, for those who work on this.
fn logs() -> bool {
    static LOGS: OnceLock<bool> = OnceLock::new();
    *LOGS.get_or_init(|| std::env::var_os("FASTSHARK_JIT_LOG").is_some())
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

type Text = Arc<OnceLock<Option<Vec<u8>>>>;
type Jobs = mpsc::Sender<(Box<Function>, Text)>;

/// Machine code that another thread is still working on.
struct Draft {
    text: Text,
    entries: Vec<usize>,
    pins: Pins,
    room: usize,
}

/// The long part of the work, which needs nothing of the page.
fn assemble(f: Function) -> Option<Vec<u8>> {
    let mut ctx = Context::for_function(f);
    // For those who work on this: `FASTSHARK_JIT_TEXT`.
    static TELL: OnceLock<bool> = OnceLock::new();
    let tell = *TELL.get_or_init(|| std::env::var_os("FASTSHARK_JIT_TEXT").is_some());
    ctx.set_disasm(tell);
    let done = match ctx.compile(&**isa()?, &mut ControlPlane::default()) {
        Ok(c) => c,
        Err(e) => {
            debug_assert!(false, "{:?}", e.inner);
            return None;
        }
    };
    if tell {
        eprintln!("{}", done.vcode.as_deref().unwrap_or_default());
    }
    done.buffer.relocs().is_empty().then(|| done.code_buffer().to_vec())
}

/// The thread that does it, while the page goes on with the interpreter.
fn workshop() -> Option<&'static Jobs> {
    static JOBS: OnceLock<Option<Jobs>> = OnceLock::new();
    JOBS.get_or_init(|| {
        let (send, jobs) = mpsc::channel::<(Box<Function>, Text)>();
        let work = move || {
            for (f, text) in jobs {
                // Nobody waits for it any more?
                if Arc::strong_count(&text) > 1 {
                    let _ = text.set(std::panic::catch_unwind(|| assemble(*f)).unwrap_or(None));
                }
            }
        };
        std::thread::Builder::new().name("jit".into()).stack_size(16 << 20).spawn(work).ok()?;
        Some(send)
    })
    .as_ref()
}

/// Translates a function, or only the loop around `pc` of a very long one.
fn translate(vm: &Vm, linked: &Linked, pc: usize) -> Option<Draft> {
    let code = &linked.code;
    let n = code.ops.len();
    let whole = n <= MAX_OPS / 2 && (pc == 0 || code.kind_is_function());
    let range = if whole {
        (0, n)
    } else {
        let end = code.ops.iter().rposition(|o| matches!(o, Op::Loop(t) if *t as usize == pc))?;
        (pc, end + 1)
    };
    if range.1 - range.0 > MAX_OPS {
        return None;
    }
    let t = Target { isa: &**isa()?, layout: layout::layout()? };
    let locals = code.locals as usize;
    let base = vm.base();
    let mut entries = Vec::new();
    if whole {
        // Variables are still empty at the beginning.
        let given = |i: usize| i < code.params as usize || code.rest == Some(i as u32);
        let values: Vec<Value> =
            (0..locals).map(|i| if given(i) { vm.stack[base + i].clone() } else { Value::Undefined }).collect();
        entries.push((0, build::shape_of(&values, locals, false)));
    }
    if pc != 0 {
        entries.push((pc, build::shape_of(&vm.stack[base..], locals, true)));
    }
    let has_loops = code.ops[range.0..range.1].iter().any(|o| matches!(o, Op::Loop(_)));
    let plan = Plan { entries, range, smooth: has_loops && linked.heat.bumps.get() < MAX_BUMPS };
    let notes = linked.heat.seen.get();
    let seen = |pc: usize| notes.map_or(0, |s| s[pc].get());
    let made = build::build(&t, vm, linked, &plan, &seen);
    let build::Built { f, entries, shapes, objects } = match made {
        Ok(m) => m,
        Err(e) => {
            if logs() {
                eprintln!("jit: {}: {e}", code.name);
            }
            return None;
        }
    };
    let room = locals + code.height as usize + 8;
    if logs() {
        eprintln!("jit: {} from {pc}: {} instructions", code.name, range.1 - range.0);
    }
    let text = Arc::new(OnceLock::new());
    let draft = Draft { text: text.clone(), entries, pins: Pins { shapes, objects }, room };
    if vm.limits.hot < AT_ONCE {
        let _ = text.set(assemble(f));
    } else {
        workshop()?.send((Box::new(f), text)).ok()?;
    }
    Some(draft)
}

/// How machine code was left.
pub enum Left {
    /// It was not entered at all.
    Refused,
    GoOn,
    /// The function has returned this.
    Done(Value),
    Error(Value),
}

impl Vm {
    /// Runs machine code for the current function from `pc`, if there is any,
    /// or if it is time to make some.
    pub(crate) fn run_machine(&mut self, linked: &Linked, pc: usize) -> Left {
        let heat = &linked.heat;
        let machine = heat.machine.borrow().clone();
        let machine = match machine {
            Some(m) => m,
            None => {
                if heat.tries.get() >= MAX_TRIES {
                    // Never again.
                    linked.count.set(0);
                    linked.next.set(u32::MAX);
                    return Left::Refused;
                }
                heat.seen.get_or_init(|| vec![Cell::new(0); linked.code.ops.len()].into());
                linked.is_warm.set(true);
                heat.calls.get_or_init(|| vec![Cell::new(0); linked.code.ops.len()].into());
                // Long functions take longer to translate.
                let long = u64::from(self.limits.hot) * linked.code.ops.len() as u64 / 400;
                let enough = u64::from(self.limits.hot) + long;
                if u64::from(linked.count.get()) < enough {
                    linked.next.set(enough.min(u64::from(u32::MAX)) as u32);
                    return Left::Refused;
                }
                if heat.draft.borrow().is_none() {
                    heat.tries.set(heat.tries.get() + 1);
                    heat.wrong.set(0);
                    let Some(d) = translate(self, linked, pc) else {
                        heat.tries.set(MAX_TRIES);
                        return Left::Refused;
                    };
                    d.pins.objects.iter().for_each(|o| self.heap.keep(*o));
                    *heat.draft.borrow_mut() = Some(Box::new(d));
                }
                if heat.draft.borrow().as_ref().is_none_or(|d| d.text.get().is_none()) {
                    // Another thread is still at work.
                    linked.next.set(linked.count.get().saturating_add(8));
                    return Left::Refused;
                }
                linked.next.set(0);
                // Next time after more notes.
                linked.count.set(self.limits.hot / 10);
                let made = heat.draft.take().and_then(|d| {
                    let text = d.text.get()?.as_ref()?;
                    let code = memory::Code::new(text)?;
                    Some(Machine { code, entries: d.entries, pins: d.pins, room: d.room })
                });
                let Some(m) = made else {
                    heat.tries.set(MAX_TRIES);
                    return Left::Refused;
                };
                let m = Rc::new(m);
                *heat.machine.borrow_mut() = Some(m.clone());
                if m.entries.first() == Some(&0) {
                    heat.room.set(m.room * 16);
                    heat.entry.set(m.code.start() as usize);
                    linked.is_ready.set(true);
                }
                m
            }
        };
        let Some(entry) = machine.entries.iter().position(|e| *e == pc) else {
            // A loop that nothing was known about when this was made.
            heat.missed.set(heat.missed.get() + 1);
            if heat.missed.get() > self.limits.hot && heat.tries.get() < MAX_TRIES {
                heat.missed.set(0);
                linked.count.set(u32::MAX);
                let old = linked.forget_machine();
                self.retired.extend(old);
            }
            return Left::Refused;
        };
        self.make_room(machine.room);
        self.budget = 4096;
        let captures = self.captures_ptr();
        // SAFETY: made by `translate`, which keeps to the layout of this very
        // program. `machine` stays alive until it returns.
        let code = unsafe {
            let f: Entry = std::mem::transmute(machine.code.start());
            f(std::ptr::from_mut(self), self.base() * 16, entry, captures)
        };
        self.how_left(linked, code)
    }

    fn how_left(&mut self, linked: &Linked, code: i64) -> Left {
        let heat = &linked.heat;
        match code {
            build::DONE => Left::Done(std::mem::take(&mut *self.result)),
            build::ERROR => Left::Error(self.machine_error.take().unwrap_or_default()),
            build::REFUSED => {
                self.guessed_wrong(linked);
                Left::Refused
            }
            build::BUMP => {
                heat.bumps.set(heat.bumps.get() + 1);
                if heat.bumps.get() == MAX_BUMPS {
                    linked.count.set(u32::MAX);
                    heat.tries.set(heat.tries.get().saturating_sub(1));
                    let old = linked.forget_machine();
                    self.retired.extend(old);
                }
                Left::GoOn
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
                // Calls of `Math.floor` and the like are left behind them.
                let before = [pc, pc.wrapping_sub(1)];
                for pc in before {
                    if let Some(Op::Call(_)) = linked.code.ops.get(pc) {
                        heat.note(pc, seen::WIDE);
                    }
                }
                self.guessed_wrong(linked);
                Left::GoOn
            }
            _ => Left::GoOn,
        }
    }

    /// Runs a function that has machine code from the start.
    #[inline]
    pub(crate) fn run_known(&mut self, linked: &Linked) -> Left {
        let heat = &linked.heat;
        let entry = heat.entry.get();
        if entry == 0 || !self.has_stack(heat.room.get()) {
            return self.run_machine(linked, 0);
        }
        self.budget = 4096;
        let captures = self.captures_ptr();
        // SAFETY: as in `run_machine`.
        let code = unsafe {
            let f: Entry = std::mem::transmute(entry);
            f(std::ptr::from_mut(self), self.base() * 16, 0, captures)
        };
        if code == build::DONE { Left::Done(std::mem::take(&mut *self.result)) } else { self.how_left(linked, code) }
    }

    /// Goes on with a function that machine code has called directly, and
    /// that did not come to its end there.
    pub(crate) fn finish_call(&mut self, code: i64) -> Res<bool> {
        let Some(linked) = self.frames.last().map(|f| f.code) else { return Ok(false) };
        let stop = self.frames.len() - 1;
        let left = self.how_left(&linked, code);
        let v = match left {
            Left::Done(v) => v,
            Left::Error(e) => {
                self.unwind(e, stop)?;
                self.run(stop)?
            }
            _ => self.run(stop)?,
        };
        self.stack.push(v);
        Ok(true)
    }

    fn read_quickly(&mut self, linked: &Linked, pc: usize) -> Res<()> {
        if self.quick_miss(linked, pc)? { Ok(()) } else { self.one_step(pc) }
    }

    /// Reads a property with a function behind it for machine code.
    pub(crate) fn ask_getter(&mut self, pc: usize) -> Res<()> {
        let Some(linked) = self.frames.last().map(|f| f.code) else { return Ok(()) };
        self.read_quickly(&linked, pc)
    }

    /// Does an instruction for machine code that knows something else about
    /// properties than what is true now.
    pub(crate) fn missed(&mut self, pc: usize) -> Res<()> {
        let Some(linked) = self.frames.last().map(|f| f.code) else { return Ok(()) };
        if linked.code.ops[pc] == Op::GetIndex {
            return self.read_quickly(&linked, pc);
        }
        let heat = &linked.heat;
        heat.misses.set(heat.misses.get() + 1);
        if heat.misses.get() > MAX_MISSES && heat.tries.get() < MAX_TRIES / 2 {
            // The interpreter knows better by now, so it is made again.
            heat.misses.set(0);
            linked.count.set(u32::MAX);
            let old = linked.forget_machine();
            self.retired.extend(old);
        }
        self.read_quickly(&linked, pc)
    }

    fn guessed_wrong(&mut self, linked: &Linked) {
        let heat = &linked.heat;
        heat.wrong.set(heat.wrong.get() + 1);
        if heat.wrong.get() > MAX_WRONG {
            let old = linked.forget_machine();
            self.retired.extend(old);
            // The notes are nearly complete, so the next one is not far away.
            linked.count.set(self.limits.hot - self.limits.hot / 50);
        }
    }
}
