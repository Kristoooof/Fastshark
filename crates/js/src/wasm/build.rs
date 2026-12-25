//! Translates one function into machine code.
//!
//! Everything that can go wrong is looked at before it happens, so the code
//! never relies on signals of the processor: addresses are compared with the
//! length of the memory, and divisions with zero.

use super::check::locals;
use super::guard::BEHIND;
use super::ops::{BlockType, FC, FD, Op, Place, access, next};
use super::read::{Module, Reader};
use super::run::{self, Trap, at};
use super::types::{FuncType, ValType};
use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::*;
use cranelift_codegen::ir::{
    AbiParam, AliasRegion, Block, BlockArg, ConstantData, Endianness, Function, InstBuilder, JumpTableData, MemFlags,
    SigRef, Signature, StackSlot, StackSlotData, StackSlotKind, TrapCode, Type, Value,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use std::collections::HashMap;
use std::sync::OnceLock;

pub fn isa() -> Option<&'static OwnedTargetIsa> {
    static ISA: OnceLock<Option<OwnedTargetIsa>> = OnceLock::new();
    ISA.get_or_init(|| {
        let mut flags = settings::builder();
        // Whoever made the module has optimized it already: more would take
        // longer and hardly help.
        flags.set("opt_level", "none").ok()?;
        flags.set("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }).ok()?;
        flags.set("unwind_info", "false").ok()?;
        // Windows wants every page of the stack to be touched in turn.
        flags.set("enable_probestack", "true").ok()?;
        flags.set("probestack_strategy", "inline").ok()?;
        cranelift_native::builder().ok()?.finish(settings::Flags::new(flags)).ok()
    })
    .as_ref()
}

/// The convention for calling functions that are written in Rust.
pub fn outside() -> CallConv {
    if cfg!(target_arch = "x86_64") { CallConv::SystemV } else { CallConv::AppleAarch64 }
}

fn native(t: ValType) -> Type {
    match t {
        ValType::I32 => I32,
        ValType::F32 => F32,
        ValType::F64 => F64,
        ValType::V128 => I8X16,
        _ => I64,
    }
}

fn signature(t: &FuncType) -> Signature {
    let mut s = Signature::new(CallConv::Tail);
    s.params.push(AbiParam::new(I64));
    s.params.extend(t.params.iter().map(|t| AbiParam::new(native(*t))));
    s.returns.extend(t.results.iter().map(|t| AbiParam::new(native(*t))));
    s
}

/// Whether the results do not all fit into registers.
pub fn needs_place(t: &FuncType) -> bool {
    let floats = t.results.iter().filter(|t| matches!(t, ValType::F32 | ValType::F64 | ValType::V128)).count();
    floats > 8 || t.results.len() - floats > 8
}

/// The code, and where in it something may go wrong.
type Text = (Vec<u8>, Vec<(u32, u8)>);

fn assemble(f: Function) -> Option<Vec<u8>> {
    assembled(f, false).map(|t| t.0)
}

fn assembled(f: Function, traps: bool) -> Option<Text> {
    let mut ctx = Context::for_function(f);
    let done = match ctx.compile(&**isa()?, &mut ControlPlane::default()) {
        Ok(c) => c,
        Err(e) => {
            debug_assert!(false, "{:?}", e.inner);
            return None;
        }
    };
    let list = if traps { done.buffer.traps() } else { &[] };
    let list = list.iter().map(|t| (t.offset, t.code.as_raw().get())).collect();
    done.buffer.relocs().is_empty().then(|| (done.code_buffer().to_vec(), list))
}

/// Why the function ended at this place of its code. Nobody keeps that, as it
/// is easy to find out again.
pub fn reason(m: &Module, i: usize, place: usize) -> Option<Trap> {
    let (f, _) = translate(m, i)?;
    let (_, list) = assembled(f, true)?;
    let code = list.iter().find(|t| t.0 as usize == place)?.1;
    Trap::from_code(code)
}

/// Space for a value in the lists that go between Rust and machine code.
pub const SLOT: i32 = 16;

fn trusted() -> MemFlags {
    MemFlags::trusted().with_endianness(Endianness::Little)
}

/// For what belongs to the instance, and may change.
fn state() -> MemFlags {
    trusted().with_alias_region(Some(AliasRegion::Vmctx))
}

/// For the memory of the module, whose addresses may be odd. Those that are
/// not there are noticed by the processor.
fn heap() -> MemFlags {
    MemFlags::new().with_endianness(Endianness::Little).with_alias_region(Some(AliasRegion::Heap))
}

/// From Rust into a function of this type: `(code, context, values)`. The
/// results take the place of the arguments.
pub fn way_in(t: &FuncType) -> Option<Vec<u8>> {
    let mut s = Signature::new(outside());
    s.params.extend([AbiParam::new(I64); 3]);
    let mut f = Function::with_name_signature(Default::default(), s);
    let mut c = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut f, &mut c);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    b.seal_block(start);
    let [code, ctx, values] = b.block_params(start).try_into().ok()?;
    let mut args = vec![ctx];
    for (i, t) in t.params.iter().enumerate() {
        args.push(b.ins().load(native(*t), trusted(), values, i as i32 * SLOT));
    }
    let sig = b.import_signature(signature(t));
    let call = b.ins().call_indirect(sig, code, &args);
    let out = b.inst_results(call).to_vec();
    for (i, v) in out.into_iter().enumerate() {
        b.ins().store(trusted(), v, values, i as i32 * SLOT);
    }
    b.ins().return_(&[]);
    b.finalize();
    assemble(f)
}

/// A function of this type that calls a script, see [`run::call_script`].
pub fn way_out(t: &FuncType) -> Option<Vec<u8>> {
    let mut f = Function::with_name_signature(Default::default(), signature(t));
    let mut c = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut f, &mut c);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    b.seal_block(start);
    let args = b.block_params(start).to_vec();
    let n = t.params.len().max(t.results.len()).max(1) as u32 * SLOT as u32;
    let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, n, 4));
    for (i, v) in args[1..].iter().enumerate() {
        b.ins().stack_store(*v, slot, i as i32 * SLOT);
    }
    let values = b.ins().stack_addr(I64, slot, 0);
    let mut s = Signature::new(outside());
    s.params.extend([AbiParam::new(I64); 2]);
    let s = b.import_signature(s);
    let to = b.ins().iconst(I64, run::call_script as *const () as i64);
    b.ins().call_indirect(s, to, &[args[0], values]);
    let out: Vec<Value> =
        t.results.iter().enumerate().map(|(i, t)| b.ins().stack_load(native(*t), slot, i as i32 * SLOT)).collect();
    b.ins().return_(&out);
    b.finalize();
    assemble(f)
}

/// Stands for a function that could not be translated.
pub fn broken(m: &Module, i: usize) -> Option<Vec<u8>> {
    let t = m.func_type((m.imported_funcs + i) as u32);
    let mut f = Function::with_name_signature(Default::default(), signature(t));
    let mut c = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut f, &mut c);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    b.seal_block(start);
    let ctx = b.block_params(start)[0];
    let store = b.ins().load(I64, trusted(), ctx, at::STORE as i32);
    let mut s = Signature::new(outside());
    s.params.extend([AbiParam::new(I64), AbiParam::new(I32)]);
    let s = b.import_signature(s);
    let to = b.ins().iconst(I64, super::stubs::exit as *const () as i64);
    let why = b.ins().iconst(I32, Trap::Broken as i64);
    b.ins().call_indirect(s, to, &[store, why]);
    b.ins().trap(TrapCode::unwrap_user(1));
    b.finalize();
    assemble(f)
}

/// The machine code of a function, and which others it calls.
pub fn function(m: &Module, i: usize) -> Option<(Vec<u8>, Vec<u32>)> {
    let (f, calls) = translate(m, i)?;
    Some((assemble(f)?, calls))
}

fn translate(m: &Module, i: usize) -> Option<(Function, Vec<u32>)> {
    let t = m.func_type((m.imported_funcs + i) as u32);
    let code = m.code[i].clone();
    let mut r = Reader::new(&m.bytes[code.clone()], code.start);
    let locals = locals(m, i, &mut r).ok()?;
    let mut f = Function::with_name_signature(Default::default(), signature(t));
    let mut c = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut f, &mut c);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    b.seal_block(start);
    let args = b.block_params(start).to_vec();
    let (body, mut touches) = (r.at(), false);
    while !r.is_done() && !touches {
        let place = match next(&mut r).ok()? {
            Op::Load(_, p) | Op::Store(_, p) | Op::LoadLane(_, p, _) | Op::StoreLane(_, p, _) => p,
            _ => continue,
        };
        touches = place.memory == 0;
    }
    let mut r = Reader::new(&m.bytes[body..code.end], body);
    let mut vars = Vec::with_capacity(locals.len());
    // Most functions with thousands of variables use few of them at a time.
    let mut zeros: HashMap<Type, Value> = HashMap::new();
    for (i, t) in locals.iter().enumerate() {
        let t = native(*t);
        let v = b.declare_var(t);
        let first = match args.get(i + 1) {
            Some(a) => *a,
            None => *zeros.entry(t).or_insert_with(|| zero(&mut b, t)),
        };
        b.def_var(v, first);
        vars.push(v);
    }
    let mut x = Build {
        m,
        b,
        ctx: args[0],
        vars,
        stack: Vec::new(),
        frames: Vec::new(),
        dead: false,
        skipped: 0,
        calls: Vec::new(),
        room: None,
        fail: None,
        first: None,
        checked: HashMap::new(),
        results: t.results.iter().map(|t| native(*t)).collect(),
    };
    x.begin();
    if touches {
        x.first = Some((x.b.declare_var(I64), x.b.declare_var(I64)));
        x.refresh(true);
    }
    let end = x.b.create_block();
    let gives: Vec<Type> = x.results.clone();
    for t in &gives {
        x.b.append_block_param(end, *t);
    }
    x.frames.push(Frame { kind: Kind::Block, after: end, gives, height: 0, reached: false });
    while !r.is_done() {
        let op = next(&mut r).ok()?;
        x.step(op);
    }
    x.finish(end);
    let calls = std::mem::take(&mut x.calls);
    x.b.seal_all_blocks();
    x.b.finalize();
    Some((f, calls))
}

fn code(why: Trap) -> TrapCode {
    TrapCode::unwrap_user(why as u8)
}

fn zero(b: &mut FunctionBuilder, t: Type) -> Value {
    match t {
        F32 => b.ins().f32const(0.0),
        F64 => b.ins().f64const(0.0),
        t if t.is_vector() => {
            let c = b.func.dfg.constants.insert(ConstantData::from(&[0u8; 16][..]));
            b.ins().vconst(t, c)
        }
        t => b.ins().iconst(t, 0),
    }
}

enum Kind {
    Block,
    Loop {
        head: Block,
        takes: Vec<Type>,
    },
    If {
        other: Block,
        takes: Vec<Value>,
    },
    Else,
    /// A `try_table`, or a `try` before its first `catch`: exceptions go
    /// there.
    Try {
        landing: Block,
    },
    /// Behind a `catch`: where the next one goes on, and the exception.
    Catch {
        other: Option<Block>,
        caught: Variable,
    },
}

struct Frame {
    kind: Kind,
    after: Block,
    gives: Vec<Type>,
    height: usize,
    /// Something jumps to `after`.
    reached: bool,
}

struct Build<'a, 'b> {
    m: &'a Module,
    b: FunctionBuilder<'b>,
    ctx: Value,
    vars: Vec<Variable>,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    /// What follows never runs, and how many blocks began since.
    dead: bool,
    skipped: usize,
    calls: Vec<u32>,
    /// Place for values that go to Rust.
    room: Option<(StackSlot, u32)>,
    /// Where the function is left with an exception.
    fail: Option<Block>,
    /// Where the first memory begins and how long it is, in registers. Only
    /// calls can change that.
    first: Option<(Variable, Variable)>,
    /// How far behind a value memory was found to be there, in this block.
    checked: HashMap<(u32, Value), u64>,
    results: Vec<Type>,
}

impl Build<'_, '_> {
    // ---- Small things ----

    fn pop(&mut self) -> Value {
        self.stack.pop().expect("checked before")
    }

    fn pop2(&mut self) -> (Value, Value) {
        let b = self.pop();
        (self.pop(), b)
    }

    fn pop3(&mut self) -> (Value, Value, Value) {
        let (b, c) = self.pop2();
        (self.pop(), b, c)
    }

    fn switch(&mut self, b: Block) {
        self.b.switch_to_block(b);
        self.checked.clear();
    }

    fn i64(&mut self, n: i64) -> Value {
        self.b.ins().iconst(I64, n)
    }

    /// Something of the instance that stays the same as long as it lives.
    fn fixed(&mut self, base: Value, at: usize) -> Value {
        let flags = trusted().with_alias_region(Some(AliasRegion::Vmctx)).with_readonly().with_can_move();
        self.b.ins().load(I64, flags, base, at as i32)
    }

    fn jump(&mut self, to: Block, args: &[Value]) {
        let args: Vec<BlockArg> = args.iter().map(|v| BlockArg::Value(*v)).collect();
        self.b.ins().jump(to, &args);
    }

    /// Calls something in Rust. All arguments but the first are 64 bits wide,
    /// as is the result.
    fn help(&mut self, f: *const (), args: &[Value], gives: bool) -> Option<Value> {
        let mut s = Signature::new(outside());
        s.params.extend(args.iter().map(|a| AbiParam::new(self.b.func.dfg.value_type(*a))));
        if gives {
            s.returns.push(AbiParam::new(I64));
        }
        let s = self.b.import_signature(s);
        let f = self.i64(f as i64);
        let call = self.b.ins().call_indirect(s, f, args);
        self.b.inst_results(call).first().copied()
    }

    /// Ends everything if this is not 0.
    fn trap_if(&mut self, bad: Value, why: Trap) {
        self.b.ins().trapnz(bad, code(why));
    }

    /// Room for so many values that go to Rust, and its address.
    fn values(&mut self, n: usize) -> Value {
        let n = n.max(1) as u32;
        let slot = match self.room {
            Some((s, have)) if have >= n => s,
            _ => {
                let size = n * SLOT as u32;
                let s = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 4));
                self.room = Some((s, n));
                s
            }
        };
        self.b.ins().stack_addr(I64, slot, 0)
    }

    fn begin(&mut self) {
        let store = self.fixed(self.ctx, at::STORE);
        let limit = self.b.ins().load(I64, state(), store, at::STACK_LIMIT as i32);
        let sp = self.b.ins().get_stack_pointer(I64);
        // Those with very many variables need more room than is kept free.
        let need = self.vars.len() as i64 * 16;
        let limit = if need > 16_000 { self.b.ins().iadd_imm(limit, need) } else { limit };
        let bad = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, limit);
        self.trap_if(bad, Trap::Stack);
    }

    /// Everything that was put off until the end.
    fn finish(&mut self, end: Block) {
        self.switch(end);
        let out = self.b.block_params(end).to_vec();
        self.b.ins().return_(&out);
        if let Some(f) = self.fail {
            self.switch(f);
            if self.m.throws {
                // Whoever called looks for exceptions.
                let types = self.results.clone();
                let out: Vec<Value> = types.into_iter().map(|t| zero(&mut self.b, t)).collect();
                self.b.ins().return_(&out);
            } else {
                self.leave(Trap::Exception);
            }
        }
    }

    fn leave(&mut self, why: Trap) {
        let store = self.fixed(self.ctx, at::STORE);
        let mut s = Signature::new(outside());
        s.params.extend([AbiParam::new(I64), AbiParam::new(I32)]);
        let s = self.b.import_signature(s);
        let f = self.i64(super::stubs::exit as *const () as i64);
        let why = self.b.ins().iconst(I32, why as i64);
        self.b.ins().call_indirect(s, f, &[store, why]);
        self.b.ins().trap(TrapCode::unwrap_user(1));
    }

    // ---- Blocks ----

    fn block_type(&self, t: BlockType) -> (usize, Vec<Type>) {
        match t {
            BlockType::Empty => (0, Vec::new()),
            BlockType::Value(t) => (0, vec![native(t)]),
            BlockType::Of(n) => {
                let t = &self.m.types[n as usize];
                (t.params.len(), t.results.iter().map(|t| native(*t)).collect())
            }
        }
    }

    fn after(&mut self, gives: &[Type]) -> Block {
        let b = self.b.create_block();
        for t in gives {
            self.b.append_block_param(b, *t);
        }
        b
    }

    fn push_frame(&mut self, kind: Kind, takes: usize, gives: Vec<Type>) {
        let after = self.after(&gives);
        let height = self.stack.len() - takes;
        self.frames.push(Frame { kind, after, gives, height, reached: false });
    }

    /// Where a jump to a label goes, and how many values it takes along.
    fn label(&mut self, n: u32) -> (Block, usize) {
        let i = self.frames.len() - 1 - n as usize;
        let f = &mut self.frames[i];
        if let Kind::Loop { head, takes } = &f.kind {
            return (*head, takes.len());
        }
        f.reached = true;
        (f.after, f.gives.len())
    }

    fn top(&self, n: usize) -> Vec<Value> {
        self.stack[self.stack.len() - n..].to_vec()
    }

    fn end_block(&mut self) {
        self.dead = true;
        self.skipped = 0;
    }

    /// The way to `after` from the end of a block.
    fn fall_out(&mut self) {
        if !self.dead {
            let f = self.frames.last_mut().expect("checked before");
            f.reached = true;
            let (after, n) = (f.after, f.gives.len());
            let out = self.top(n);
            self.jump(after, &out);
        }
    }

    fn end(&mut self) {
        self.fall_out();
        let f = self.frames.pop().expect("checked before");
        let mut reached = f.reached;
        match f.kind {
            Kind::If { other, takes } => {
                // There was no `else`.
                self.switch(other);
                self.jump(f.after, &takes);
                reached = true;
            }
            Kind::Catch { other: Some(b), .. } => {
                self.switch(b);
                self.throw_on(self.frames.len());
            }
            Kind::Try { landing } if !self.is_filled(landing) => {
                self.switch(landing);
                self.throw_on(self.frames.len());
            }
            _ => {}
        }
        self.stack.truncate(f.height);
        self.dead = !reached;
        if self.frames.is_empty() {
            return;
        }
        if reached {
            self.switch(f.after);
            self.stack.extend(self.b.block_params(f.after).to_vec());
        } else {
            self.skipped = 0;
        }
    }

    fn is_filled(&self, b: Block) -> bool {
        self.b.func.layout.is_block_inserted(b)
    }

    fn skip(&mut self, op: &Op) -> bool {
        match op {
            Op::Block(_) | Op::Loop(_) | Op::If(_) | Op::Try(_) | Op::TryTable(..) => self.skipped += 1,
            Op::End | Op::Delegate(_) if self.skipped > 0 => self.skipped -= 1,
            Op::End | Op::Delegate(_) => return false,
            Op::Else | Op::Catch(_) | Op::CatchAll if self.skipped == 0 => return false,
            _ => {}
        }
        true
    }

    // ---- Exceptions ----

    /// Goes on with the exception that is on its way, outside of the frame
    /// with this number.
    fn throw_on(&mut self, outside: usize) {
        let landing = self.frames[..outside].iter().rev().find_map(|f| match f.kind {
            Kind::Try { landing } => Some(landing),
            _ => None,
        });
        let to = match (landing, self.fail) {
            (Some(b), _) | (None, Some(b)) => b,
            _ => {
                let b = self.b.create_block();
                self.b.set_cold_block(b);
                self.fail = Some(b);
                b
            }
        };
        self.b.ins().jump(to, &[]);
    }

    /// Looks for an exception after a call that may have made one.
    fn look(&mut self) {
        let store = self.fixed(self.ctx, at::STORE);
        let flag = self.b.ins().load(I64, state(), store, at::PENDING as i32);
        let (bad, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(bad);
        self.b.ins().brif(flag, bad, &[], on, &[]);
        self.b.switch_to_block(bad);
        self.throw_on(self.frames.len());
        self.switch(on);
    }

    /// Whether the exception is one of these.
    fn is_tag(&mut self, tag: u32) -> Value {
        let n = self.i64(tag.into());
        self.help(run::is_tag as *const (), &[self.ctx, n], true).expect("a result")
    }

    /// Takes the exception; the values it has are put on the stack.
    fn take(&mut self, tag: Option<u32>) -> Value {
        let types: Vec<Type> = match tag {
            Some(t) => {
                let t = &self.m.types[self.m.tags[t as usize] as usize];
                t.params.iter().map(|t| native(*t)).collect()
            }
            None => Vec::new(),
        };
        let room = self.values(types.len());
        let count = self.i64(types.len() as i64);
        let e = self.help(run::catch as *const (), &[self.ctx, room, count], true).expect("a result");
        for (i, t) in types.into_iter().enumerate() {
            let v = self.b.ins().load(t, trusted(), room, i as i32 * SLOT);
            self.stack.push(v);
        }
        e
    }

    // ---- Memory ----

    fn memory(&mut self, n: u32) -> Value {
        if n == 0 {
            return self.fixed(self.ctx, at::FIRST_MEMORY);
        }
        let all = self.fixed(self.ctx, at::MEMORIES);
        self.fixed(all, n as usize * 8)
    }

    /// After something that may have moved the first memory.
    fn refresh(&mut self, always: bool) {
        let Some((base, length)) = self.first else { return };
        // Those with short addresses never move.
        if !always && !self.m.memories[0].wide {
            return;
        }
        let def = self.memory(0);
        let b = self.b.ins().load(I64, state(), def, at::BASE as i32);
        self.b.def_var(base, b);
        if self.m.memories[0].wide {
            let n = self.b.ins().load(I64, state(), def, at::LENGTH as i32);
            self.b.def_var(length, n);
        }
    }

    fn base_of(&mut self, n: u32) -> Value {
        if let (0, Some((base, _))) = (n, self.first) {
            return self.b.use_var(base);
        }
        let def = self.memory(n);
        self.b.ins().load(I64, state(), def, at::BASE as i32)
    }

    fn length_of(&mut self, n: u32) -> Value {
        if let (0, Some((_, length)), true) = (n, self.first, self.m.memories[n as usize].wide) {
            return self.b.use_var(length);
        }
        let def = self.memory(n);
        self.b.ins().load(I64, state(), def, at::LENGTH as i32)
    }

    /// An index as 64 bits.
    fn wide(&mut self, v: Value) -> Value {
        if self.b.func.dfg.value_type(v) == I64 { v } else { self.b.ins().uextend(I64, v) }
    }

    /// The address of something in memory. What is added to it fits into an
    /// instruction.
    fn address(&mut self, p: &Place, index: Value, size: u32) -> (Value, i32) {
        let wide = self.m.memories[p.memory as usize].wide;
        self.checked_address(p, index, size, wide || p.offset + u64::from(size) > BEHIND)
    }

    /// The same, perhaps after making sure that all of it is there.
    fn checked_address(&mut self, p: &Place, index: Value, size: u32, check: bool) -> (Value, i32) {
        let base = self.base_of(p.memory);
        let i = self.wide(index);
        let end = p.offset.saturating_add(size.into());
        let known = self.checked.get(&(p.memory, index)).is_some_and(|have| *have >= end);
        if check && !known {
            let len = self.length_of(p.memory);
            let end64 = self.i64(end as i64);
            let (sum, over) = self.b.ins().uadd_overflow(i, end64);
            let far = self.b.ins().icmp(IntCC::UnsignedGreaterThan, sum, len);
            let bad = self.b.ins().bor(over, far);
            self.trap_if(bad, Trap::Memory);
            self.checked.insert((p.memory, index), end);
        }
        let place = self.b.ins().iadd(base, i);
        match i32::try_from(p.offset) {
            Ok(o) => (place, o),
            Err(_) => {
                let o = self.i64(p.offset as i64);
                (self.b.ins().iadd(place, o), 0)
            }
        }
    }

    fn load(&mut self, code: u32, p: Place) {
        let i = self.pop();
        let (a, o) = self.address(&p, i, access(code).1);
        let f = heap();
        let v = match code {
            0x28 => self.b.ins().load(I32, f, a, o),
            0x29 => self.b.ins().load(I64, f, a, o),
            0x2A => self.b.ins().load(F32, f, a, o),
            0x2B => self.b.ins().load(F64, f, a, o),
            0x2C => self.b.ins().sload8(I32, f, a, o),
            0x2D => self.b.ins().uload8(I32, f, a, o),
            0x2E => self.b.ins().sload16(I32, f, a, o),
            0x2F => self.b.ins().uload16(I32, f, a, o),
            0x30 => self.b.ins().sload8(I64, f, a, o),
            0x31 => self.b.ins().uload8(I64, f, a, o),
            0x32 => self.b.ins().sload16(I64, f, a, o),
            0x33 => self.b.ins().uload16(I64, f, a, o),
            0x34 => self.b.ins().sload32(f, a, o),
            0x35 => self.b.ins().uload32(f, a, o),
            _ => {
                let v = match code - FD {
                    1 => self.b.ins().sload8x8(f, a, o),
                    2 => self.b.ins().uload8x8(f, a, o),
                    3 => self.b.ins().sload16x4(f, a, o),
                    4 => self.b.ins().uload16x4(f, a, o),
                    5 => self.b.ins().sload32x2(f, a, o),
                    6 => self.b.ins().uload32x2(f, a, o),
                    n @ 7..=10 => {
                        let (t, all) = [(I8, I8X16), (I16, I16X8), (I32, I32X4), (I64, I64X2)][n as usize - 7];
                        let v = self.b.ins().load(t, f, a, o);
                        self.b.ins().splat(all, v)
                    }
                    n @ (92 | 93) => {
                        let (t, all) = if n == 92 { (I32, I32X4) } else { (I64, I64X2) };
                        let v = self.b.ins().load(t, f, a, o);
                        self.b.ins().scalar_to_vector(all, v)
                    }
                    _ => self.b.ins().load(I8X16, f, a, o),
                };
                self.bytes(v)
            }
        };
        self.stack.push(v);
    }

    fn store(&mut self, code: u32, p: Place) {
        let (i, v) = self.pop2();
        let (a, o) = self.address(&p, i, access(code).1);
        let f = heap();
        match code {
            0x3A | 0x3C => self.b.ins().istore8(f, v, a, o),
            0x3B | 0x3D => self.b.ins().istore16(f, v, a, o),
            0x3E => self.b.ins().istore32(f, v, a, o),
            _ => self.b.ins().store(f, v, a, o),
        };
    }

    /// The number on top of the stack, if it is known and small.
    fn few(&self) -> Option<u32> {
        use cranelift_codegen::ir::{InstructionData, Opcode, ValueDef};
        let ValueDef::Result(i, _) = self.b.func.dfg.value_def(*self.stack.last()?) else { return None };
        match self.b.func.dfg.insts[i] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => {
                u32::try_from(imm.bits()).ok().filter(|n| *n <= 64)
            }
            _ => None,
        }
    }

    /// Copies a few bytes. All are read before any is written.
    fn copy_few(&mut self, to: (u32, Value), from: (u32, Value), n: u32) {
        let place = |memory| Place { memory, offset: 0, align: 0 };
        // Nothing may be written if a part of it is not there.
        let (a, _) = self.checked_address(&place(to.0), to.1, n, true);
        let (b, _) = self.checked_address(&place(from.0), from.1, n, true);
        let (mut at, mut parts) = (0, Vec::new());
        for (size, t) in [(16, I8X16), (8, I64), (4, I32), (2, I16), (1, I8)] {
            while n - at >= size {
                parts.push((at as i32, self.b.ins().load(t, heap(), b, at as i32)));
                at += size;
            }
        }
        for (at, v) in parts {
            self.b.ins().store(heap(), v, a, at);
        }
    }

    // ---- Calls ----

    /// The code and context of a function, by its number.
    fn known(&mut self, f: u32) -> (Value, Value, bool) {
        let imported = self.m.imported_funcs as u32;
        if f < imported {
            let all = self.fixed(self.ctx, at::IMPORTS);
            let r = self.fixed(all, f as usize * 8);
            let code = self.b.ins().load(I64, state(), r, at::CODE as i32);
            return (code, self.fixed(r, at::CONTEXT), true);
        }
        let place = at::FUNCS + (f - imported) as usize * at::FUNC;
        self.calls.push(f - imported);
        let code = self.b.ins().load(I64, state(), self.ctx, (place + at::CODE) as i32);
        (code, self.ctx, self.m.throws)
    }

    /// The same for one in a table, which has to have the right type.
    fn table_entry(&mut self, of: u32, table: u32) -> (Value, Value) {
        let i = self.pop();
        let place = self.element(table, i, Trap::Undefined);
        let flags = trusted().with_alias_region(Some(AliasRegion::Table));
        let r = self.b.ins().load(I64, flags, place, 0);
        let none = self.b.ins().icmp_imm(IntCC::Equal, r, 0);
        self.trap_if(none, Trap::Uninitialized);
        let own = self.b.ins().load(I32, trusted().with_readonly(), r, at::TYPE as i32);
        let bad = self.b.ins().icmp_imm(IntCC::NotEqual, own, i64::from(self.m.numbers[of as usize]));
        self.trap_if(bad, Trap::Signature);
        let code = self.b.ins().load(I64, state(), r, at::CODE as i32);
        (code, self.fixed(r, at::CONTEXT))
    }

    fn sig_of(&mut self, t: &FuncType) -> SigRef {
        self.b.import_signature(signature(t))
    }

    fn call(&mut self, t: &FuncType, code: Value, ctx: Value, may_throw: bool) {
        let mut args = vec![ctx];
        args.extend(self.stack.drain(self.stack.len() - t.params.len()..));
        let sig = self.sig_of(t);
        let call = self.b.ins().call_indirect(sig, code, &args);
        let out = self.b.inst_results(call).to_vec();
        self.stack.extend(out);
        self.refresh(false);
        if may_throw {
            self.look();
        }
    }

    /// The address of an element of a table that is there.
    fn element(&mut self, table: u32, i: Value, why: Trap) -> Value {
        let def = self.table(table);
        let len = self.b.ins().load(I64, state(), def, at::LENGTH as i32);
        let i = self.wide(i);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        self.trap_if(bad, why);
        let base = self.b.ins().load(I64, state(), def, at::BASE as i32);
        let i = self.b.ins().ishl_imm(i, 3);
        self.b.ins().iadd(base, i)
    }

    fn table(&mut self, n: u32) -> Value {
        let all = self.fixed(self.ctx, at::TABLES);
        self.fixed(all, n as usize * 8)
    }

    fn global(&mut self, n: u32) -> Value {
        let all = self.fixed(self.ctx, at::GLOBALS);
        self.fixed(all, n as usize * 8)
    }

    /// Something that Rust does; it says whether that worked.
    fn bulk(&mut self, f: *const (), n: usize, more: [u32; 2], why: Trap) {
        let mut args = vec![self.ctx];
        for v in self.top(n) {
            args.push(self.wide(v));
        }
        self.stack.truncate(self.stack.len() - n);
        for m in more {
            args.push(self.i64(m.into()));
        }
        let ok = self.help(f, &args, true).expect("a result");
        let bad = self.b.ins().icmp_imm(IntCC::Equal, ok, 0);
        self.trap_if(bad, why);
    }

    // ---- Instructions ----

    fn step(&mut self, op: Op) {
        if self.frames.is_empty() || self.dead && self.skip(&op) {
            return;
        }
        match op {
            Op::Nop => {}
            Op::Unreachable => {
                self.b.ins().trap(code(Trap::Unreachable));
                self.end_block();
            }
            Op::Block(t) => {
                let (n, gives) = self.block_type(t);
                self.push_frame(Kind::Block, n, gives);
            }
            Op::Loop(t) => {
                let (n, gives) = self.block_type(t);
                let takes: Vec<Type> = self.top(n).iter().map(|v| self.b.func.dfg.value_type(*v)).collect();
                let head = self.after(&takes);
                let args = self.top(n);
                self.jump(head, &args);
                self.push_frame(Kind::Loop { head, takes }, n, gives);
                self.stack.truncate(self.stack.len() - n);
                self.switch(head);
                self.stack.extend(self.b.block_params(head).to_vec());
                // The page may want to end.
                let store = self.fixed(self.ctx, at::STORE);
                let flag = self.fixed(store, at::STOP);
                let stop = self.b.ins().uload8(I32, trusted(), flag, 0);
                self.trap_if(stop, Trap::Stopped);
            }
            Op::If(t) => {
                let c = self.pop();
                let (n, gives) = self.block_type(t);
                let (then, other) = (self.b.create_block(), self.b.create_block());
                self.b.ins().brif(c, then, &[], other, &[]);
                self.switch(then);
                self.push_frame(Kind::If { other, takes: self.top(n) }, n, gives);
            }
            Op::Else => {
                self.fall_out();
                let f = self.frames.last_mut().expect("checked before");
                let Kind::If { other, takes } = std::mem::replace(&mut f.kind, Kind::Else) else { return };
                let height = f.height;
                self.stack.truncate(height);
                self.stack.extend(takes);
                self.switch(other);
                self.dead = false;
            }
            Op::End => self.end(),
            Op::Try(t) => {
                let (n, gives) = self.block_type(t);
                let landing = self.b.create_block();
                self.b.set_cold_block(landing);
                self.push_frame(Kind::Try { landing }, n, gives);
            }
            Op::TryTable(t, all) => {
                let (n, gives) = self.block_type(t);
                let (landing, body) = (self.b.create_block(), self.b.create_block());
                self.b.set_cold_block(landing);
                self.b.ins().jump(body, &[]);
                self.switch(landing);
                let height = self.stack.len();
                let mut open = true;
                for c in all {
                    let next = self.b.create_block();
                    if let Some(tag) = c.tag {
                        let hit = self.b.create_block();
                        let yes = self.is_tag(tag);
                        self.b.ins().brif(yes, hit, &[], next, &[]);
                        self.switch(hit);
                    }
                    let e = self.take(c.tag);
                    if c.whole {
                        self.stack.push(e);
                    }
                    let (to, count) = self.label(c.label);
                    let args = self.top(count);
                    self.jump(to, &args);
                    self.stack.truncate(height);
                    if c.tag.is_none() {
                        open = false;
                        break;
                    }
                    self.switch(next);
                }
                if open {
                    self.throw_on(self.frames.len());
                }
                self.switch(body);
                self.push_frame(Kind::Try { landing }, n, gives);
            }
            Op::Catch(_) | Op::CatchAll => {
                self.fall_out();
                let f = self.frames.last_mut().expect("checked before");
                let (from, height) = (std::mem::replace(&mut f.kind, Kind::Block), f.height);
                self.stack.truncate(height);
                let start = match from {
                    Kind::Try { landing } => landing,
                    Kind::Catch { other: Some(b), .. } => b,
                    _ => return,
                };
                self.switch(start);
                self.dead = false;
                let (mut other, mut tag) = (None, None);
                if let Op::Catch(t) = op {
                    let (hit, next) = (self.b.create_block(), self.b.create_block());
                    let yes = self.is_tag(t);
                    self.b.ins().brif(yes, hit, &[], next, &[]);
                    self.switch(hit);
                    (other, tag) = (Some(next), Some(t));
                }
                let e = self.take(tag);
                let caught = self.b.declare_var(I64);
                self.b.def_var(caught, e);
                self.frames.last_mut().expect("checked before").kind = Kind::Catch { other, caught };
            }
            Op::Delegate(n) => {
                self.fall_out();
                let f = self.frames.pop().expect("checked before");
                if let Kind::Try { landing } = f.kind {
                    self.switch(landing);
                    self.throw_on(self.frames.len() - n as usize);
                }
                self.stack.truncate(f.height);
                self.dead = !f.reached;
                self.skipped = 0;
                if f.reached {
                    self.switch(f.after);
                    self.stack.extend(self.b.block_params(f.after).to_vec());
                }
            }
            Op::Throw(t) => {
                let count = self.m.types[self.m.tags[t as usize] as usize].params.len();
                let room = self.values(count);
                for (i, v) in self.top(count).into_iter().enumerate() {
                    self.b.ins().store(trusted(), v, room, i as i32 * SLOT);
                }
                let t = self.i64(t.into());
                self.help(run::throw as *const (), &[self.ctx, t, room], false);
                self.throw_on(self.frames.len());
                self.end_block();
            }
            Op::Rethrow(_) | Op::ThrowRef => {
                let e = match op {
                    Op::Rethrow(n) => match self.frames[self.frames.len() - 1 - n as usize].kind {
                        Kind::Catch { caught, .. } => self.b.use_var(caught),
                        _ => return,
                    },
                    _ => {
                        let e = self.pop();
                        let none = self.b.ins().icmp_imm(IntCC::Equal, e, 0);
                        self.trap_if(none, Trap::Null);
                        e
                    }
                };
                let store = self.fixed(self.ctx, at::STORE);
                self.b.ins().store(state(), e, store, at::PENDING as i32);
                self.throw_on(self.frames.len());
                self.end_block();
            }
            Op::Br(n) => {
                let (to, count) = self.label(n);
                let args = self.top(count);
                self.jump(to, &args);
                self.end_block();
            }
            Op::BrIf(n) => {
                let c = self.pop();
                self.branch(c, n, false);
            }
            Op::BrOnNull(n) => {
                let r = self.pop();
                let none = self.b.ins().icmp_imm(IntCC::Equal, r, 0);
                self.branch(none, n, false);
                self.stack.push(r);
            }
            Op::BrOnNonNull(n) => {
                let r = *self.stack.last().expect("checked before");
                let some = self.b.ins().icmp_imm(IntCC::NotEqual, r, 0);
                self.branch(some, n, true);
            }
            Op::BrTable(all, last) => {
                let i = self.pop();
                let mut calls = Vec::with_capacity(all.len());
                for n in all.iter().chain([&last]) {
                    let (to, count) = self.label(*n);
                    let args: Vec<BlockArg> = self.top(count).into_iter().map(BlockArg::Value).collect();
                    calls.push(self.b.func.dfg.block_call(to, &args));
                }
                let last = calls.pop().expect("the last one");
                let table = self.b.create_jump_table(JumpTableData::new(last, &calls));
                self.b.ins().br_table(i, table);
                self.end_block();
            }
            Op::Return => {
                let out = self.top(self.results.len());
                self.b.ins().return_(&out);
                self.end_block();
            }
            Op::Call(f) => {
                let m = self.m;
                let (code, ctx, may) = self.known(f);
                self.call(m.func_type(f), code, ctx, may);
            }
            Op::CallIndirect { of, table } => {
                let m = self.m;
                let (code, ctx) = self.table_entry(of, table);
                self.call(&m.types[of as usize], code, ctx, true);
            }
            Op::ReturnCall(f) => {
                let m = self.m;
                let (code, ctx, _) = self.known(f);
                self.last_call(m.func_type(f), code, ctx);
            }
            Op::ReturnCallIndirect { of, table } => {
                let m = self.m;
                let (code, ctx) = self.table_entry(of, table);
                self.last_call(&m.types[of as usize], code, ctx);
            }
            Op::Drop => drop(self.pop()),
            Op::Select(_) => {
                let (a, b, c) = self.pop3();
                let v = self.b.ins().select(c, a, b);
                self.stack.push(v);
            }
            Op::LocalGet(n) => {
                let v = self.b.use_var(self.vars[n as usize]);
                self.stack.push(v);
            }
            Op::LocalSet(n) => {
                let v = self.pop();
                self.b.def_var(self.vars[n as usize], v);
            }
            Op::LocalTee(n) => {
                let v = *self.stack.last().expect("checked before");
                self.b.def_var(self.vars[n as usize], v);
            }
            Op::GlobalGet(n) => {
                let (t, _) = &self.m.globals[n as usize];
                let (of, mutable) = (native(t.of), t.mutable);
                let g = self.global(n);
                let flags = if mutable { state() } else { state().with_readonly() };
                let v = self.b.ins().load(of, flags, g, 0);
                self.stack.push(v);
            }
            Op::GlobalSet(n) => {
                let v = self.pop();
                let g = self.global(n);
                self.b.ins().store(state(), v, g, 0);
            }
            Op::TableGet(n) => {
                let i = self.pop();
                let place = self.element(n, i, Trap::Table);
                let v = self.b.ins().load(I64, trusted().with_alias_region(Some(AliasRegion::Table)), place, 0);
                self.stack.push(v);
            }
            Op::TableSet(n) => {
                let (i, v) = self.pop2();
                let place = self.element(n, i, Trap::Table);
                self.b.ins().store(trusted().with_alias_region(Some(AliasRegion::Table)), v, place, 0);
            }
            Op::Load(code, p) => self.load(code, p),
            Op::Store(code, p) => self.store(code, p),
            Op::LoadLane(code, p, lane) => {
                let (i, v) = self.pop2();
                let (a, o) = self.address(&p, i, access(code).1);
                let (t, all) = [(I8, I8X16), (I16, I16X8), (I32, I32X4), (I64, I64X2)][(code - FD - 84) as usize];
                let one = self.b.ins().load(t, heap(), a, o);
                let v = self.cast(v, all);
                let v = self.b.ins().insertlane(v, one, lane);
                let v = self.bytes(v);
                self.stack.push(v);
            }
            Op::StoreLane(code, p, lane) => {
                let (i, v) = self.pop2();
                let (a, o) = self.address(&p, i, access(code).1);
                let all = [I8X16, I16X8, I32X4, I64X2][(code - FD - 88) as usize];
                let v = self.cast(v, all);
                let v = self.b.ins().extractlane(v, lane);
                self.b.ins().store(heap(), v, a, o);
            }
            Op::MemorySize(n) => {
                let def = self.memory(n);
                let len = self.b.ins().load(I64, state(), def, at::LENGTH as i32);
                let v = self.b.ins().ushr_imm(len, 16);
                self.push_index(v, self.m.memories[n as usize].wide);
            }
            Op::MemoryGrow(n) => {
                let by = self.pop();
                let (by, n64) = (self.wide(by), self.i64(n.into()));
                let v = self.help(run::memory_grow as *const (), &[self.ctx, n64, by], true).expect("a result");
                self.push_index(v, self.m.memories[n as usize].wide);
                self.refresh(true);
            }
            Op::I32Const(v) => {
                let v = self.b.ins().iconst(I32, i64::from(v as u32));
                self.stack.push(v);
            }
            Op::I64Const(v) => {
                let v = self.i64(v);
                self.stack.push(v);
            }
            Op::F32Const(v) => {
                let v = self.b.ins().f32const(cranelift_codegen::ir::immediates::Ieee32::with_bits(v));
                self.stack.push(v);
            }
            Op::F64Const(v) => {
                let v = self.b.ins().f64const(cranelift_codegen::ir::immediates::Ieee64::with_bits(v));
                self.stack.push(v);
            }
            Op::V128Const(v) => {
                let c = self.b.func.dfg.constants.insert(ConstantData::from(&v[..]));
                let v = self.b.ins().vconst(I8X16, c);
                self.stack.push(v);
            }
            Op::RefNull(_) => {
                let v = self.i64(0);
                self.stack.push(v);
            }
            Op::RefIsNull => {
                let v = self.pop();
                let v = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                self.push_bool(v);
            }
            Op::RefAsNonNull => {
                let v = *self.stack.last().expect("checked before");
                let none = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                self.trap_if(none, Trap::Null);
            }
            Op::RefFunc(f) => {
                let imported = self.m.imported_funcs as u32;
                let v = if f < imported {
                    let all = self.fixed(self.ctx, at::IMPORTS);
                    self.fixed(all, f as usize * 8)
                } else {
                    self.b.ins().iadd_imm(self.ctx, (at::FUNCS + (f - imported) as usize * at::FUNC) as i64)
                };
                self.stack.push(v);
            }
            Op::MemoryInit { data, memory } => {
                self.bulk(run::memory_init as *const (), 3, [data, memory], Trap::Memory);
            }
            Op::DataDrop(d) => {
                let d = self.i64(d.into());
                self.help(run::data_drop as *const (), &[self.ctx, d], false);
            }
            Op::MemoryCopy { to, from } if self.few().is_some() => {
                let n = self.few().unwrap_or_default();
                let (a, b, _) = self.pop3();
                self.copy_few((to, a), (from, b), n);
            }
            Op::MemoryCopy { to, from } => self.bulk(run::memory_copy as *const (), 3, [to, from], Trap::Memory),
            Op::MemoryFill(n) => self.bulk(run::memory_fill as *const (), 3, [n, 0], Trap::Memory),
            Op::TableInit { elem, table } => {
                self.bulk(run::table_init as *const (), 3, [elem, table], Trap::Table);
            }
            Op::ElemDrop(e) => {
                let e = self.i64(e.into());
                self.help(run::elem_drop as *const (), &[self.ctx, e], false);
            }
            Op::TableCopy { to, from } => self.bulk(run::table_copy as *const (), 3, [to, from], Trap::Table),
            Op::TableFill(n) => self.bulk(run::table_fill as *const (), 3, [n, 0], Trap::Table),
            Op::TableGrow(n) => {
                let (v, by) = self.pop2();
                let (by, n64) = (self.wide(by), self.i64(n.into()));
                let v = self.help(run::table_grow as *const (), &[self.ctx, n64, v, by], true).expect("a result");
                self.push_index(v, self.m.tables[n as usize].0.limits.wide);
            }
            Op::TableSize(n) => {
                let def = self.table(n);
                let v = self.b.ins().load(I64, state(), def, at::LENGTH as i32);
                self.push_index(v, self.m.tables[n as usize].0.limits.wide);
            }
            Op::Plain(code) if code >= FD => self.vector(code - FD),
            Op::Plain(code) => self.plain(code),
            Op::Shuffle(l) => {
                let (a, b) = self.pop2();
                let mask = self.b.func.dfg.immediates.push(ConstantData::from(&l[..]));
                let v = self.b.ins().shuffle(a, b, mask);
                self.stack.push(v);
            }
            Op::Lane(code, lane) => self.lane(code - FD, lane),
        }
    }

    fn push_index(&mut self, v: Value, wide: bool) {
        let v = if wide { v } else { self.b.ins().ireduce(I32, v) };
        self.stack.push(v);
    }

    fn push_bool(&mut self, v: Value) {
        let v = self.b.ins().uextend(I32, v);
        self.stack.push(v);
    }

    /// Goes to a label if this is not 0. With `drops` the topmost value only
    /// goes along.
    fn branch(&mut self, c: Value, n: u32, drops: bool) {
        let (to, count) = self.label(n);
        let args: Vec<BlockArg> = self.top(count).into_iter().map(BlockArg::Value).collect();
        let on = self.b.create_block();
        self.b.ins().brif(c, to, &args, on, &[]);
        self.b.switch_to_block(on);
        if drops {
            self.pop();
        }
    }

    fn last_call(&mut self, t: &FuncType, code: Value, ctx: Value) {
        let mut args = vec![ctx];
        args.extend(self.stack.drain(self.stack.len() - t.params.len()..));
        // Inside of a `try` it is not the last call of all, but the standard
        // wants the exception to leave the function.
        let sig = self.sig_of(t);
        self.b.ins().return_call_indirect(sig, code, &args);
        self.end_block();
    }

    // ---- Numbers ----

    fn compare(&mut self, how: IntCC) {
        let (a, b) = self.pop2();
        let v = self.b.ins().icmp(how, a, b);
        self.push_bool(v);
    }

    fn compare_floats(&mut self, how: FloatCC) {
        let (a, b) = self.pop2();
        let v = self.b.ins().fcmp(how, a, b);
        self.push_bool(v);
    }

    fn divide(&mut self, signed: bool, rest: bool) {
        let (a, b) = self.pop2();
        let t = self.b.func.dfg.value_type(a);
        let none = self.b.ins().icmp_imm(IntCC::Equal, b, 0);
        self.trap_if(none, if rest { Trap::Remainder } else { Trap::Zero });
        let v = if !signed {
            if rest { self.b.ins().urem(a, b) } else { self.b.ins().udiv(a, b) }
        } else {
            let minus = self.b.ins().icmp_imm(IntCC::Equal, b, -1);
            if rest {
                // The rest of a division by -1 is 0 for all numbers.
                let one = self.b.ins().iconst(t, 1);
                let b = self.b.ins().select(minus, one, b);
                self.b.ins().srem(a, b)
            } else {
                let least = if t == I32 { i64::from(i32::MIN) } else { i64::MIN };
                let least = self.b.ins().icmp_imm(IntCC::Equal, a, least);
                let both = self.b.ins().band(minus, least);
                self.trap_if(both, Trap::Unrepresentable);
                self.b.ins().sdiv(a, b)
            }
        };
        self.stack.push(v);
    }

    /// A float as a whole number, if it is near one of this type.
    fn truncate(&mut self, to: Type, signed: bool) {
        let v = self.pop();
        let from = self.b.func.dfg.value_type(v);
        // The first numbers outside, on both sides. All of them are exact.
        let (low, high) = match (to == I32, signed) {
            (true, true) => (-2147483649.0, 2147483648.0),
            (true, false) => (-1.0, 4294967296.0),
            (false, true) => (-9223372036854775808.0, 9223372036854775808.0),
            (false, false) => (-1.0, 18446744073709551616.0),
        };
        // The one below is only there in the larger of the two types.
        let or_equal = to == I64 && signed || to == I32 && signed && from == F32;
        let (low, high) = if from == F32 {
            let low = if or_equal && to == I32 { -2147483648.0 } else { low };
            (self.b.ins().f32const(low as f32), self.b.ins().f32const(high as f32))
        } else {
            (self.b.ins().f64const(low), self.b.ins().f64const(high))
        };
        let how = if or_equal { FloatCC::GreaterThanOrEqual } else { FloatCC::GreaterThan };
        let a = self.b.ins().fcmp(how, v, low);
        let b = self.b.ins().fcmp(FloatCC::LessThan, v, high);
        let ok = self.b.ins().band(a, b);
        let bad = self.b.ins().icmp_imm(IntCC::Equal, ok, 0);
        self.trap_if(bad, Trap::Unrepresentable);
        self.stack.push(v);
        self.saturate(to, signed);
    }

    fn saturate(&mut self, to: Type, signed: bool) {
        let v = self.pop();
        let v = if signed { self.b.ins().fcvt_to_sint_sat(to, v) } else { self.b.ins().fcvt_to_uint_sat(to, v) };
        self.stack.push(v);
    }

    fn plain(&mut self, code: u32) {
        const INTS: [IntCC; 10] = [
            IntCC::Equal,
            IntCC::NotEqual,
            IntCC::SignedLessThan,
            IntCC::UnsignedLessThan,
            IntCC::SignedGreaterThan,
            IntCC::UnsignedGreaterThan,
            IntCC::SignedLessThanOrEqual,
            IntCC::UnsignedLessThanOrEqual,
            IntCC::SignedGreaterThanOrEqual,
            IntCC::UnsignedGreaterThanOrEqual,
        ];
        const FLOATS: [FloatCC; 6] = [
            FloatCC::Equal,
            FloatCC::NotEqual,
            FloatCC::LessThan,
            FloatCC::GreaterThan,
            FloatCC::LessThanOrEqual,
            FloatCC::GreaterThanOrEqual,
        ];
        match code {
            0x45 | 0x50 => {
                let v = self.pop();
                let v = self.b.ins().icmp_imm(IntCC::Equal, v, 0);
                return self.push_bool(v);
            }
            0x46..=0x4F => return self.compare(INTS[code as usize - 0x46]),
            0x51..=0x5A => return self.compare(INTS[code as usize - 0x51]),
            0x5B..=0x60 => return self.compare_floats(FLOATS[code as usize - 0x5B]),
            0x61..=0x66 => return self.compare_floats(FLOATS[code as usize - 0x61]),
            0x6D | 0x7F => return self.divide(true, false),
            0x6E | 0x80 => return self.divide(false, false),
            0x6F | 0x81 => return self.divide(true, true),
            0x70 | 0x82 => return self.divide(false, true),
            0xA8 | 0xAA => return self.truncate(I32, true),
            0xA9 | 0xAB => return self.truncate(I32, false),
            0xAE | 0xB0 => return self.truncate(I64, true),
            0xAF | 0xB1 => return self.truncate(I64, false),
            FC.. => return self.saturate(if code < FC + 4 { I32 } else { I64 }, code & 1 == 0),
            _ => {}
        }
        let two = matches!(code, 0x6A..=0x78 | 0x7C..=0x8A | 0x92..=0x98 | 0xA0..=0xA6);
        let (a, b) = if two {
            self.pop2()
        } else {
            let a = self.pop();
            (a, a)
        };
        let i = self.b.ins();
        let bits = MemFlags::new().with_endianness(Endianness::Little);
        let v = match code {
            0x67 | 0x79 => i.clz(a),
            0x68 | 0x7A => i.ctz(a),
            0x69 | 0x7B => i.popcnt(a),
            0x6A | 0x7C => i.iadd(a, b),
            0x6B | 0x7D => i.isub(a, b),
            0x6C | 0x7E => i.imul(a, b),
            0x71 | 0x83 => i.band(a, b),
            0x72 | 0x84 => i.bor(a, b),
            0x73 | 0x85 => i.bxor(a, b),
            0x74 | 0x86 => i.ishl(a, b),
            0x75 | 0x87 => i.sshr(a, b),
            0x76 | 0x88 => i.ushr(a, b),
            0x77 | 0x89 => i.rotl(a, b),
            0x78 | 0x8A => i.rotr(a, b),
            0x8B | 0x99 => i.fabs(a),
            0x8C | 0x9A => i.fneg(a),
            0x8D | 0x9B => i.ceil(a),
            0x8E | 0x9C => i.floor(a),
            0x8F | 0x9D => i.trunc(a),
            0x90 | 0x9E => i.nearest(a),
            0x91 | 0x9F => i.sqrt(a),
            0x92 | 0xA0 => i.fadd(a, b),
            0x93 | 0xA1 => i.fsub(a, b),
            0x94 | 0xA2 => i.fmul(a, b),
            0x95 | 0xA3 => i.fdiv(a, b),
            0x96 | 0xA4 => i.fmin(a, b),
            0x97 | 0xA5 => i.fmax(a, b),
            0x98 | 0xA6 => i.fcopysign(a, b),
            0xA7 => i.ireduce(I32, a),
            0xAC => i.sextend(I64, a),
            0xAD => i.uextend(I64, a),
            0xB2 | 0xB4 => i.fcvt_from_sint(F32, a),
            0xB3 | 0xB5 => i.fcvt_from_uint(F32, a),
            0xB6 => i.fdemote(F32, a),
            0xB7 | 0xB9 => i.fcvt_from_sint(F64, a),
            0xB8 | 0xBA => i.fcvt_from_uint(F64, a),
            0xBB => i.fpromote(F64, a),
            0xBC => i.bitcast(I32, bits, a),
            0xBD => i.bitcast(I64, bits, a),
            0xBE => i.bitcast(F32, bits, a),
            0xBF => i.bitcast(F64, bits, a),
            _ => {
                let (from, to) = match code {
                    0xC0 => (I8, I32),
                    0xC1 => (I16, I32),
                    0xC2 => (I8, I64),
                    0xC3 => (I16, I64),
                    _ => (I32, I64),
                };
                let v = i.ireduce(from, a);
                self.b.ins().sextend(to, v)
            }
        };
        self.stack.push(v);
    }

    // ---- Vectors ----

    fn cast(&mut self, v: Value, to: Type) -> Value {
        if self.b.func.dfg.value_type(v) == to {
            return v;
        }
        self.b.ins().bitcast(to, MemFlags::new().with_endianness(Endianness::Little), v)
    }

    /// The form in which all vectors are kept.
    fn bytes(&mut self, v: Value) -> Value {
        self.cast(v, I8X16)
    }

    fn give(&mut self, v: Value) {
        let v = self.bytes(v);
        self.stack.push(v);
    }

    fn one(&mut self, t: Type) -> Value {
        let v = self.pop();
        self.cast(v, t)
    }

    fn two(&mut self, t: Type) -> (Value, Value) {
        let b = self.one(t);
        (self.one(t), b)
    }

    fn lane(&mut self, code: u32, lane: u8) {
        let t = match code {
            21..=23 => I8X16,
            24..=26 => I16X8,
            27 | 28 => I32X4,
            29 | 30 => I64X2,
            31 | 32 => F32X4,
            _ => F64X2,
        };
        match code {
            23 | 26 | 28 | 30 | 32 | 34 => {
                let mut x = self.pop();
                let v = self.one(t);
                if matches!(code, 23 | 26) {
                    x = self.b.ins().ireduce(t.lane_type(), x);
                }
                let v = self.b.ins().insertlane(v, x, lane);
                self.give(v);
            }
            _ => {
                let v = self.one(t);
                let v = self.b.ins().extractlane(v, lane);
                let v = match code {
                    21 | 24 => self.b.ins().sextend(I32, v),
                    22 | 25 => self.b.ins().uextend(I32, v),
                    _ => v,
                };
                self.stack.push(v);
            }
        }
    }

    /// Both halves of two vectors with whole numbers, made twice as wide.
    fn widened(&mut self, t: Type, signed: bool, high: bool) -> Value {
        let v = self.one(t);
        match (signed, high) {
            (true, false) => self.b.ins().swiden_low(v),
            (true, true) => self.b.ins().swiden_high(v),
            (false, false) => self.b.ins().uwiden_low(v),
            (false, true) => self.b.ins().uwiden_high(v),
        }
    }

    fn vector(&mut self, code: u32) {
        const FOR: [IntCC; 10] = [
            IntCC::Equal,
            IntCC::NotEqual,
            IntCC::SignedLessThan,
            IntCC::UnsignedLessThan,
            IntCC::SignedGreaterThan,
            IntCC::UnsignedGreaterThan,
            IntCC::SignedLessThanOrEqual,
            IntCC::UnsignedLessThanOrEqual,
            IntCC::SignedGreaterThanOrEqual,
            IntCC::UnsignedGreaterThanOrEqual,
        ];
        const FLOATS: [FloatCC; 6] = [
            FloatCC::Equal,
            FloatCC::NotEqual,
            FloatCC::LessThan,
            FloatCC::GreaterThan,
            FloatCC::LessThanOrEqual,
            FloatCC::GreaterThanOrEqual,
        ];
        let kind = match code {
            96..=123 => I8X16,
            124..=159 => I16X8,
            160..=191 => I32X4,
            192..=223 => I64X2,
            224..=235 => F32X4,
            _ => F64X2,
        };
        macro_rules! one {
            ($t:expr, $f:ident) => {{
                let v = self.one($t);
                self.b.ins().$f(v)
            }};
        }
        macro_rules! two {
            ($t:expr, $f:ident) => {{
                let (a, b) = self.two($t);
                self.b.ins().$f(a, b)
            }};
        }
        let v = match code {
            14 | 0x100 => two!(I8X16, swizzle),
            15..=20 => {
                let mut x = self.pop();
                let t = [I8X16, I16X8, I32X4, I64X2, F32X4, F64X2][code as usize - 15];
                if code < 17 {
                    x = self.b.ins().ireduce(t.lane_type(), x);
                }
                self.b.ins().splat(t, x)
            }
            35..=64 => {
                let t = [I8X16, I16X8, I32X4][(code as usize - 35) / 10];
                let (a, b) = self.two(t);
                self.b.ins().icmp(FOR[(code as usize - 35) % 10], a, b)
            }
            65..=76 => {
                let (a, b) = self.two(if code < 71 { F32X4 } else { F64X2 });
                self.b.ins().fcmp(FLOATS[(code as usize - 65) % 6], a, b)
            }
            77 => one!(I8X16, bnot),
            78 => two!(I8X16, band),
            79 => two!(I8X16, band_not),
            80 => two!(I8X16, bor),
            81 => two!(I8X16, bxor),
            82 | 0x109..=0x10C => {
                let c = self.pop();
                let (a, b) = self.pop2();
                self.b.ins().bitselect(c, a, b)
            }
            83 => {
                let v = one!(I8X16, vany_true);
                return self.push_bool(v);
            }
            94 => {
                let v = self.one(F64X2);
                self.b.ins().fvdemote(v)
            }
            95 => one!(F32X4, fvpromote_low),
            96 | 128 | 160 | 192 => one!(kind, iabs),
            97 | 129 | 161 | 193 => one!(kind, ineg),
            98 => one!(I8X16, popcnt),
            99 | 131 | 163 | 195 => {
                let v = one!(kind, vall_true);
                return self.push_bool(v);
            }
            100 | 132 | 164 | 196 => {
                let v = self.one(kind);
                let v = self.b.ins().vhigh_bits(I32, v);
                self.stack.push(v);
                return;
            }
            101 => two!(I16X8, snarrow),
            102 => two!(I16X8, unarrow),
            133 => two!(I32X4, snarrow),
            134 => two!(I32X4, unarrow),
            103 => one!(F32X4, ceil),
            104 => one!(F32X4, floor),
            105 => one!(F32X4, trunc),
            106 => one!(F32X4, nearest),
            116 => one!(F64X2, ceil),
            117 => one!(F64X2, floor),
            122 => one!(F64X2, trunc),
            148 => one!(F64X2, nearest),
            107..=109 | 139..=141 | 171..=173 | 203..=205 => {
                let by = self.pop();
                let v = self.one(kind);
                // Only the bits that name a place in the lane count.
                let by = self.b.ins().band_imm(by, i64::from(kind.lane_bits()) - 1);
                match code % 32 {
                    11 => self.b.ins().ishl(v, by),
                    12 => self.b.ins().sshr(v, by),
                    _ => self.b.ins().ushr(v, by),
                }
            }
            110 | 142 | 174 | 206 => two!(kind, iadd),
            111 | 143 => two!(kind, sadd_sat),
            112 | 144 => two!(kind, uadd_sat),
            113 | 145 | 177 | 209 => two!(kind, isub),
            114 | 146 => two!(kind, ssub_sat),
            115 | 147 => two!(kind, usub_sat),
            149 | 181 | 213 => two!(kind, imul),
            118 | 150 | 182 => two!(kind, smin),
            119 | 151 | 183 => two!(kind, umin),
            120 | 152 | 184 => two!(kind, smax),
            121 | 153 | 185 => two!(kind, umax),
            123 | 155 => two!(kind, avg_round),
            124..=127 => {
                let from = if code < 126 { I8X16 } else { I16X8 };
                let v = self.one(from);
                let i = |s: &mut Self, high| {
                    s.stack.push(v);
                    s.widened(from, code & 1 == 0, high)
                };
                let (a, b) = (i(self, false), i(self, true));
                self.b.ins().iadd_pairwise(a, b)
            }
            130 | 0x111 => two!(I16X8, sqmul_round_sat),
            135..=138 | 167..=170 | 199..=202 => {
                let from = [I8X16, I16X8, I32X4][(code as usize - 135) / 32];
                let n = (code - 135) % 32;
                self.widened(from, n < 2, n & 1 == 1)
            }
            156..=159 | 188..=191 | 220..=223 => {
                let from = [I8X16, I16X8, I32X4][(code as usize - 156) / 32];
                let n = (code - 156) % 32;
                let b = self.widened(from, n < 2, n & 1 == 1);
                let a = self.widened(from, n < 2, n & 1 == 1);
                self.b.ins().imul(a, b)
            }
            186 => {
                let (a, b) = self.two(I16X8);
                let (al, bl) = (self.b.ins().swiden_low(a), self.b.ins().swiden_low(b));
                let (ah, bh) = (self.b.ins().swiden_high(a), self.b.ins().swiden_high(b));
                let (l, h) = (self.b.ins().imul(al, bl), self.b.ins().imul(ah, bh));
                self.b.ins().iadd_pairwise(l, h)
            }
            214..=219 => {
                let how = [FOR[0], FOR[1], FOR[2], FOR[4], FOR[6], FOR[8]][code as usize - 214];
                let (a, b) = self.two(I64X2);
                self.b.ins().icmp(how, a, b)
            }
            224 | 236 => one!(kind, fabs),
            225 | 237 => one!(kind, fneg),
            227 | 239 => one!(kind, sqrt),
            228 | 240 => two!(kind, fadd),
            229 | 241 => two!(kind, fsub),
            230 | 242 => two!(kind, fmul),
            231 | 243 => two!(kind, fdiv),
            232 | 244 | 0x10D | 0x10F => two!(if code == 0x10D { F32X4 } else { kind }, fmin),
            233 | 245 | 0x10E | 0x110 => two!(if code == 0x10E { F32X4 } else { kind }, fmax),
            234 | 235 | 246 | 247 => {
                let (a, b) = self.two(kind);
                let small = matches!(code, 234 | 246);
                let (x, y) = if small { (b, a) } else { (a, b) };
                let c = self.b.ins().fcmp(FloatCC::LessThan, x, y);
                let (a, b, c) = (self.bytes(a), self.bytes(b), self.bytes(c));
                self.b.ins().bitselect(c, b, a)
            }
            248 | 0x101 => {
                let v = self.one(F32X4);
                self.b.ins().fcvt_to_sint_sat(I32X4, v)
            }
            249 | 0x102 => {
                let v = self.one(F32X4);
                self.b.ins().fcvt_to_uint_sat(I32X4, v)
            }
            250 => {
                let v = self.one(I32X4);
                self.b.ins().fcvt_from_sint(F32X4, v)
            }
            251 => {
                let v = self.one(I32X4);
                self.b.ins().fcvt_from_uint(F32X4, v)
            }
            252 | 253 | 0x103 | 0x104 => {
                let v = self.one(F64X2);
                let none = zero(&mut self.b, I64X2);
                if matches!(code, 252 | 0x103) {
                    let v = self.b.ins().fcvt_to_sint_sat(I64X2, v);
                    self.b.ins().snarrow(v, none)
                } else {
                    let v = self.b.ins().fcvt_to_uint_sat(I64X2, v);
                    self.b.ins().uunarrow(v, none)
                }
            }
            254 => {
                let v = self.one(I32X4);
                let v = self.b.ins().swiden_low(v);
                self.b.ins().fcvt_from_sint(F64X2, v)
            }
            255 => {
                let v = self.one(I32X4);
                let v = self.b.ins().uwiden_low(v);
                self.b.ins().fcvt_from_uint(F64X2, v)
            }
            0x105..=0x108 => {
                let t = if code < 0x107 { F32X4 } else { F64X2 };
                let c = self.one(t);
                let (a, b) = self.two(t);
                let p = self.b.ins().fmul(a, b);
                if code & 1 == 1 { self.b.ins().fadd(p, c) } else { self.b.ins().fsub(c, p) }
            }
            _ => {
                // The two products of bytes: added in pairs, and once more.
                let add = (code == 0x113).then(|| self.one(I32X4));
                let (a, b) = self.two(I8X16);
                let (al, bl) = (self.b.ins().swiden_low(a), self.b.ins().swiden_low(b));
                let (ah, bh) = (self.b.ins().swiden_high(a), self.b.ins().swiden_high(b));
                let (l, h) = (self.b.ins().imul(al, bl), self.b.ins().imul(ah, bh));
                let sum = self.b.ins().iadd_pairwise(l, h);
                match add {
                    Some(c) => {
                        let (l, h) = (self.b.ins().swiden_low(sum), self.b.ins().swiden_high(sum));
                        let sum = self.b.ins().iadd_pairwise(l, h);
                        self.b.ins().iadd(sum, c)
                    }
                    None => sum,
                }
            }
        };
        self.give(v);
    }
}
