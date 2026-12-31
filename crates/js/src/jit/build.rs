//! Turns the instructions of a function into machine code.
//!
//! While building, every variable and every value on the stack is known to be
//! somewhere: as a plain number in a register, or in its usual place in
//! memory, where the interpreter would have it. Guesses about types come from
//! what the interpreter has seen. When one turns out wrong, everything goes
//! back to its usual place and the interpreter goes on from there.

use super::help::{self, Helper};
use super::layout::Layout;
use super::{Known, seen};
use crate::ast::FunctionKind;
use crate::code::{Op, Special};
use crate::object::{Element, Kind, Linked, Site};
use crate::props::{DICTIONARY, MISSING};
use crate::realm::k;
use crate::slots::{NEAR, Slots};
use crate::value::{Obj, Value as Js};
use crate::vm::{LEXICAL, Vm};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::{F32, F64, I8, I32, I64};
use cranelift_codegen::ir::{AbiParam, AliasRegion, Block, Function, InstBuilder, MemFlags, SigRef, Signature, Value};
use cranelift_codegen::isa::{CallConv, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use std::collections::BTreeMap;

/// How the code came back.
pub const REFUSED: i64 = 0;
/// A guess was wrong; the interpreter goes on.
pub const WRONG: i64 = 1;
/// The interpreter goes on because it has to do the next instruction.
pub const GO_ON: i64 = 2;
/// The same, but it was expected to be able to do it.
pub const BUMP: i64 = 5;
pub const ERROR: i64 = 3;
/// The function has returned; the value is in `Vm::result`.
pub const DONE: i64 = 4;

/// What is known about a value from one part of the code to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Int,
    Num,
    Bool,
    Obj,
    Undefined,
    Null,
    /// In its usual place in memory.
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum V {
    Const(i32),
    Int(Value),
    Num(Value),
    Bool(Value),
    Obj(Value),
    Undefined,
    Null,
    /// In its usual place, which owns it.
    Mem,
    /// A variable that is in memory. Never beyond an instruction that
    /// changes the variable.
    Local(u32),
    /// One of the constants of the function.
    Shared(u32),
    /// Two words that somebody else owns.
    Pair(Value, Value),
}

impl V {
    fn ty(self) -> Ty {
        match self {
            V::Const(_) | V::Int(_) => Ty::Int,
            V::Num(_) => Ty::Num,
            V::Bool(_) => Ty::Bool,
            V::Obj(_) => Ty::Obj,
            V::Undefined => Ty::Undefined,
            V::Null => Ty::Null,
            _ => Ty::Any,
        }
    }

    fn is_number(self) -> bool {
        matches!(self, V::Const(_) | V::Int(_) | V::Num(_))
    }
}

#[derive(Clone, Copy, Debug)]
struct Var {
    v: V,
    /// Memory holds the same.
    synced: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    locals: Vec<(Ty, bool)>,
    stack: Vec<Ty>,
}

fn join(a: Ty, b: Ty) -> Ty {
    match (a, b) {
        _ if a == b => a,
        (Ty::Int, Ty::Num) | (Ty::Num, Ty::Int) => Ty::Num,
        _ => Ty::Any,
    }
}

impl Shape {
    /// The most that holds for both.
    fn join(&self, o: &Shape) -> Shape {
        let locals = self.locals.iter().zip(&o.locals).map(|(a, b)| (join(a.0, b.0), a.1 && b.1));
        Shape {
            locals: locals.map(|(t, s)| (t, s || t == Ty::Any)).collect(),
            stack: self.stack.iter().zip(&o.stack).map(|(a, b)| join(*a, *b)).collect(),
        }
    }
}

/// Everything that is the same for all functions.
pub struct Target<'a> {
    pub isa: &'a dyn TargetIsa,
    pub layout: &'static Layout,
}

pub struct Exit {
    block: Block,
    pc: usize,
    code: i64,
    locals: Vec<Var>,
    stack: Vec<V>,
}

struct Places {
    int: Option<Variable>,
    num: Option<Variable>,
}

pub struct Builder<'a, 'b> {
    b: FunctionBuilder<'b>,
    vm: &'a Vm,
    linked: &'a Linked,
    ops: &'a [Op],
    l: &'static Layout,
    call_conv: CallConv,
    sigs: Vec<(usize, SigRef)>,
    seen: &'a dyn Fn(usize) -> u8,
    /// Start of the instructions that are translated, and the end.
    range: (usize, usize),

    blocks: BTreeMap<usize, Block>,
    /// What has to hold at the beginning of a block.
    shapes: &'a mut BTreeMap<usize, Shape>,
    /// Set if one of these was too much.
    weaker: bool,
    slots: Vec<Places>,
    vm_ptr: Variable,
    frame: Variable,
    /// Distance of the frame from the start of the stack, in bytes.
    offset: Variable,
    /// Variables of outer functions.
    captures: Variable,
    /// How many rounds loops still have before the interpreter looks after
    /// everything. In memory it would be the slowest part of a short loop.
    rounds: Variable,

    locals: Vec<Var>,
    stack: Vec<V>,
    exits: Vec<Exit>,
    /// The place where the shared error exit is.
    error: Option<Block>,
    pc: usize,
    /// The instruction before has done this one as well.
    skip: bool,
    leads: Vec<bool>,
    log: bool,
    smooth: bool,
    pub shapes_used: Vec<u32>,
    pub objects_used: Vec<Obj>,
}

type Failed = &'static str;

fn mem() -> MemFlags {
    MemFlags::trusted()
}

/// The variables of the function, which nothing else refers to except what is
/// called.
fn own() -> MemFlags {
    MemFlags::trusted().with_alias_region(Some(AliasRegion::Vmctx))
}

pub struct Plan {
    /// Where the code can be entered for sure, and what is known there.
    pub entries: Vec<(usize, Shape)>,
    pub range: (usize, usize),
    /// Whether what is not expected ends the code, instead of a call in the
    /// middle of it. Then the variables of a loop can stay in registers.
    pub smooth: bool,
}

pub fn shape_of(values: &[Js], locals: usize, prefer_int: bool) -> Shape {
    let ty = |v: &Js| match v {
        Js::Num(n) if prefer_int && f64::from(*n as i32) == *n && (*n != 0.0 || n.is_sign_positive()) => Ty::Int,
        Js::Num(_) => Ty::Num,
        Js::Bool(_) => Ty::Bool,
        Js::Obj(_) => Ty::Obj,
        Js::Undefined => Ty::Undefined,
        Js::Null => Ty::Null,
        _ => Ty::Any,
    };
    Shape {
        locals: values[..locals].iter().map(|v| (ty(v), true)).collect(),
        stack: values[locals..].iter().map(ty).collect(),
    }
}

/// A function before it is turned into bytes.
pub struct Built {
    pub f: Function,
    pub entries: Vec<usize>,
    /// What it knows by number.
    pub shapes: Vec<u32>,
    pub objects: Vec<Obj>,
}

/// Builds until all guesses about where blocks begin agree.
pub fn build(t: &Target, vm: &Vm, linked: &Linked, plan: &Plan, seen: &dyn Fn(usize) -> u8) -> Result<Built, Failed> {
    let call_conv = t.isa.default_call_conv();
    let mut sig = Signature::new(call_conv);
    sig.params.extend([I64, I64, I64, I64].map(AbiParam::new));
    sig.returns.push(AbiParam::new(I64));
    let mut shapes = BTreeMap::new();
    shapes.extend(plan.entries.iter().cloned());
    for _ in 0..24 {
        let mut f = Function::with_name_signature(Default::default(), sig.clone());
        let mut ctx = FunctionBuilderContext::new();
        let mut b = Builder::new(
            FunctionBuilder::new(&mut f, &mut ctx),
            t.layout,
            call_conv,
            vm,
            linked,
            plan,
            seen,
            &mut shapes,
        );
        let entries = b.run(plan)?;
        if b.weaker {
            continue;
        }
        let used = std::mem::take(&mut b.shapes_used);
        let objects = std::mem::take(&mut b.objects_used);
        b.b.seal_all_blocks();
        b.b.finalize();
        return Ok(Built { f, entries, shapes: used, objects });
    }
    Err("no agreement")
}

impl<'a, 'b> Builder<'a, 'b> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        mut b: FunctionBuilder<'b>,
        l: &'static Layout,
        call_conv: CallConv,
        vm: &'a Vm,
        linked: &'a Linked,
        plan: &Plan,
        seen: &'a dyn Fn(usize) -> u8,
        shapes: &'a mut BTreeMap<usize, Shape>,
    ) -> Self {
        let [vm_ptr, frame, offset, captures] = [I64; 4].map(|t| b.declare_var(t));
        let rounds = b.declare_var(I32);
        Builder {
            b,
            vm,
            linked,
            ops: &linked.code.ops,
            l,
            call_conv,
            sigs: Vec::new(),
            seen,
            range: plan.range,
            blocks: BTreeMap::new(),
            shapes,
            weaker: false,
            slots: Vec::new(),
            vm_ptr,
            frame,
            offset,
            captures,
            rounds,
            locals: Vec::new(),
            stack: Vec::new(),
            exits: Vec::new(),
            error: None,
            pc: 0,
            skip: false,
            leads: Vec::new(),
            log: super::logs(),
            smooth: plan.smooth,
            shapes_used: Vec::new(),
            objects_used: Vec::new(),
        }
    }

    // ---- Blocks ----

    fn block(&mut self, pc: usize) -> Block {
        if let Some(b) = self.blocks.get(&pc) {
            return *b;
        }
        let b = self.b.create_block();
        self.blocks.insert(pc, b);
        b
    }

    /// Whether some instruction jumps here, or the code may be entered here.
    fn leaders(&self, plan: &Plan) -> (Vec<bool>, Vec<usize>) {
        let (from, to) = self.range;
        let mut leads = vec![false; self.ops.len() + 1];
        let mut entries: Vec<usize> = plan.entries.iter().map(|e| e.0).collect();
        entries.iter().for_each(|e| leads[*e] = true);
        for op in &self.ops[from..to] {
            let mut op = *op;
            let is_loop = matches!(op, Op::Loop(_));
            if let Some(t) = op.target() {
                let t = *t as usize;
                leads[t] = true;
                if is_loop && (from..to).contains(&t) && !entries.contains(&t) {
                    entries.push(t);
                }
            }
        }
        for op in &self.ops[from..to] {
            if let Op::Choose(i) = op {
                self.linked.code.choices[*i as usize].targets.iter().for_each(|t| leads[*t as usize] = true);
            }
        }
        (leads, entries)
    }

    fn run(&mut self, plan: &Plan) -> Result<Vec<usize>, Failed> {
        let first = self.b.create_block();
        self.b.append_block_params_for_function_params(first);
        // The first block has to come first; what it does is known last.
        let gate = self.b.create_block();
        self.b.switch_to_block(first);
        let params = self.b.block_params(first).to_vec();
        self.b.def_var(self.vm_ptr, params[0]);
        self.b.def_var(self.offset, params[1]);
        self.b.def_var(self.captures, params[3]);
        let rounds = self.b.ins().iconst(I32, 4096);
        self.b.def_var(self.rounds, rounds);
        self.reload_frame();
        self.b.ins().jump(gate, &[]);
        let (leads, entries) = self.leaders(plan);
        self.leads.clone_from(&leads);
        let (from, to) = self.range;
        let mut reachable = false;
        for (pc, leads) in leads.iter().enumerate().take(to).skip(from) {
            self.pc = pc;
            if *leads {
                if reachable {
                    self.jump(pc)?;
                }
                reachable = self.shapes.contains_key(&pc);
                if reachable {
                    self.begin(pc);
                }
            }
            if reachable && !std::mem::take(&mut self.skip) {
                reachable = self.instruction(self.ops[pc])?;
            }
        }
        if reachable {
            self.leave(to, GO_ON);
        }
        // Loops that nothing leads to cannot be entered either.
        let entries: Vec<usize> = entries.into_iter().filter(|e| self.shapes.contains_key(e)).collect();
        self.b.switch_to_block(gate);
        self.enter(&params, &entries);
        self.finish_exits();
        Ok(entries)
    }

    /// Checks for each entry whether everything is as expected there.
    fn enter(&mut self, params: &[Value], entries: &[usize]) {
        let refused = self.b.create_block();
        for (i, pc) in entries.iter().enumerate() {
            let shape = self.shapes[pc].clone();
            let (yes, no) = (self.b.create_block(), self.b.create_block());
            let hit = self.b.ins().icmp_imm(IntCC::Equal, params[2], i as i64);
            self.b.ins().brif(hit, yes, &[], no, &[]);
            self.b.switch_to_block(yes);
            let n = shape.locals.len();
            for (i, t) in shape.locals.iter().map(|l| l.0).chain(shape.stack.iter().copied()).enumerate() {
                if t == Ty::Any {
                    continue;
                }
                let (w, p) = self.load_words(i);
                let tag = self.tag_of(w);
                let want = self.tag(t);
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(want));
                self.or_else(ok, refused);
                let v = match t {
                    Ty::Int => {
                        let f = self.b.ins().bitcast(F64, mem_cast(), p);
                        let (i, ok) = self.exact_int(f);
                        self.or_else(ok, refused);
                        V::Int(i)
                    }
                    Ty::Num => V::Num(self.b.ins().bitcast(F64, mem_cast(), p)),
                    Ty::Bool => V::Bool(self.flag(w)),
                    Ty::Obj => V::Obj(self.high(w)),
                    Ty::Undefined => V::Undefined,
                    _ => V::Null,
                };
                self.keep(i, v, t);
            }
            debug_assert_eq!(n, self.linked.code.locals as usize);
            let to = self.block(*pc);
            self.b.ins().jump(to, &[]);
            self.b.switch_to_block(no);
        }
        self.b.ins().jump(refused, &[]);
        self.b.switch_to_block(refused);
        let code = self.b.ins().iconst(I64, REFUSED);
        self.b.ins().return_(&[code]);
    }

    /// Goes on, or elsewhere if this is false.
    fn or_else(&mut self, ok: Value, other: Block) {
        let next = self.b.create_block();
        self.b.ins().brif(ok, next, &[], other, &[]);
        self.b.switch_to_block(next);
    }

    /// Takes over what the blocks before have left.
    fn begin(&mut self, pc: usize) {
        let b = self.block(pc);
        self.b.switch_to_block(b);
        let shape = self.shapes[&pc].clone();
        let n = shape.locals.len();
        self.locals =
            shape.locals.iter().enumerate().map(|(i, (t, s))| Var { v: self.kept(i, *t), synced: *s }).collect();
        self.stack = shape.stack.iter().enumerate().map(|(i, t)| self.kept(n + i, *t)).collect();
    }

    fn slot(&mut self, i: usize, num: bool) -> Variable {
        while self.slots.len() <= i {
            self.slots.push(Places { int: None, num: None });
        }
        let old = if num { self.slots[i].num } else { self.slots[i].int };
        if let Some(v) = old {
            return v;
        }
        let v = self.b.declare_var(if num { F64 } else { I32 });
        let s = &mut self.slots[i];
        *(if num { &mut s.num } else { &mut s.int }) = Some(v);
        v
    }

    fn kept(&mut self, i: usize, t: Ty) -> V {
        match t {
            Ty::Num => {
                let v = self.slot(i, true);
                V::Num(self.b.use_var(v))
            }
            Ty::Int | Ty::Bool | Ty::Obj => {
                let v = self.slot(i, false);
                let v = self.b.use_var(v);
                match t {
                    Ty::Int => V::Int(v),
                    Ty::Bool => V::Bool(v),
                    _ => V::Obj(v),
                }
            }
            Ty::Undefined => V::Undefined,
            Ty::Null => V::Null,
            Ty::Any => V::Mem,
        }
    }

    /// Leaves a value for the next block, as `t` there.
    fn keep(&mut self, i: usize, v: V, t: Ty) {
        match t {
            Ty::Num => {
                let n = self.num(v);
                let s = self.slot(i, true);
                self.b.def_var(s, n);
            }
            Ty::Int => {
                let n = self.int(v);
                let s = self.slot(i, false);
                self.b.def_var(s, n);
            }
            Ty::Bool | Ty::Obj => {
                if let V::Bool(v) | V::Obj(v) = v {
                    let s = self.slot(i, false);
                    self.b.def_var(s, v);
                }
            }
            _ => {}
        }
    }

    fn shape(&self) -> Shape {
        Shape {
            locals: self.locals.iter().map(|l| (l.v.ty(), l.synced || l.v.ty() == Ty::Any)).collect(),
            stack: self.stack.iter().map(|v| v.ty()).collect(),
        }
    }

    /// Ends the block by going to another one.
    fn jump(&mut self, pc: usize) -> Result<(), Failed> {
        if !(self.range.0..self.range.1).contains(&pc) {
            self.leave(pc, GO_ON);
            return Ok(());
        }
        let now = self.shape();
        let want = match self.shapes.get(&pc) {
            None => {
                self.shapes.insert(pc, now.clone());
                now
            }
            Some(s) => {
                if s.stack.len() != now.stack.len() {
                    return Err("uneven stack");
                }
                let j = s.join(&now);
                if j != *s {
                    self.weaker = true;
                    self.shapes.insert(pc, j.clone());
                }
                j
            }
        };
        let n = want.locals.len();
        for i in 0..n {
            let (t, synced) = want.locals[i];
            if synced || t == Ty::Any {
                self.sync(i);
            }
            let v = self.locals[i].v;
            self.keep(i, v, if v.ty() == Ty::Any { Ty::Any } else { t });
        }
        for i in 0..want.stack.len() {
            if want.stack[i] == Ty::Any {
                self.settle(i);
            }
            let v = self.stack[i];
            self.keep(n + i, v, if v.ty() == Ty::Any { Ty::Any } else { want.stack[i] });
        }
        let to = self.block(pc);
        self.b.ins().jump(to, &[]);
        Ok(())
    }

    /// Goes to `pc` if `yes`, and to the next instruction otherwise. `then`
    /// changes the state on the way to `pc`.
    fn branch(&mut self, yes: Value, pc: usize, then: impl FnOnce(&mut Self)) -> Result<(), Failed> {
        self.branch_on(yes, true, pc, then)
    }

    /// Goes to `pc` if `c` is as wanted.
    fn branch_on(&mut self, c: Value, want: bool, pc: usize, then: impl FnOnce(&mut Self)) -> Result<(), Failed> {
        let (away, on) = (self.b.create_block(), self.b.create_block());
        let (yes, no) = if want { (away, on) } else { (on, away) };
        self.b.ins().brif(c, yes, &[], no, &[]);
        self.b.switch_to_block(away);
        let before = (self.locals.clone(), self.stack.clone());
        then(self);
        self.jump(pc)?;
        (self.locals, self.stack) = before;
        self.b.switch_to_block(on);
        Ok(())
    }

    /// Goes to one of many places.
    fn choose(&mut self, i: usize) -> Result<(), Failed> {
        let linked = self.linked;
        let choice = &linked.code.choices[i];
        let top = self.stack.len() - 1;
        let v = self.stack[top];
        let other = self.b.create_block();
        let mut blocks: Vec<(u32, Block)> = vec![(choice.targets[0], other)];
        let mut on = Switch::new();
        let mut entry = |s: &mut Self, key: u32, place: u16| {
            let t = choice.targets[place as usize];
            let known = blocks.iter().find(|b| b.0 == t).map(|b| b.1);
            let block = known.unwrap_or_else(|| s.b.create_block());
            if known.is_none() {
                blocks.push((t, block));
            }
            if block != other {
                on.set_entry(key.into(), block);
            }
        };
        let by = if let Some(small) = choice.small().filter(|_| v.is_number()) {
            small.for_each(|(n, place)| entry(self, n as u32, place));
            if let V::Num(f) = v {
                let n = self.b.ins().fcvt_to_sint_sat(I32, f);
                let back = self.b.ins().fcvt_from_sint(F64, n);
                let ok = self.b.ins().fcmp(FloatCC::Equal, f, back);
                self.or_else(ok, other);
                n
            } else {
                self.int(v)
            }
        } else {
            (1..choice.targets.len()).for_each(|p| entry(self, p as u32, p as u16));
            let (a, b) = self.words(v, self.home(top));
            let zero = self.b.ins().iconst(I64, 0);
            let at = self.b.ins().iconst(I64, std::ptr::from_ref(choice) as i64);
            let place = self.call(Helper::Choose, &[at, a, b.unwrap_or(zero)]);
            self.b.ins().ireduce(I32, place)
        };
        on.emit(&mut self.b, by, other);
        for (t, block) in blocks {
            self.b.switch_to_block(block);
            let before = (self.locals.clone(), self.stack.clone());
            self.jump(t as usize)?;
            (self.locals, self.stack) = before;
        }
        Ok(())
    }

    // ---- Leaving ----

    /// A block that hands everything to the interpreter at `pc`.
    fn exit(&mut self, pc: usize, code: i64) -> Block {
        let block = self.b.create_block();
        self.b.set_cold_block(block);
        self.exits.push(Exit { block, pc, code, locals: self.locals.clone(), stack: self.stack.clone() });
        block
    }

    fn leave(&mut self, pc: usize, code: i64) {
        let b = self.exit(pc, code);
        self.b.ins().jump(b, &[]);
    }

    /// Goes on only if a guess was right.
    fn guard(&mut self, ok: Value) {
        let e = self.exit(self.pc, WRONG);
        self.or_else(ok, e);
    }

    fn finish_exits(&mut self) {
        while let Some(e) = self.exits.pop() {
            self.b.switch_to_block(e.block);
            (self.locals, self.stack) = (e.locals, e.stack);
            self.settle_all();
            self.store_height();
            let vm = self.b.use_var(self.vm_ptr);
            let pc = self.b.ins().iconst(I64, e.pc as i64);
            self.b.ins().store(mem(), pc, vm, self.l.pc);
            let code = self.b.ins().iconst(I64, e.code);
            self.b.ins().return_(&[code]);
        }
        if let Some(b) = self.error {
            self.b.switch_to_block(b);
            let code = self.b.block_params(b)[0];
            self.b.ins().return_(&[code]);
        }
    }

    fn store_height(&mut self) {
        let n = self.locals.len() + self.stack.len();
        let offset = self.b.use_var(self.offset);
        let bytes = self.b.ins().iadd_imm(offset, n as i64 * 16);
        let n = self.b.ins().ushr_imm(bytes, 4);
        let vm = self.b.use_var(self.vm_ptr);
        self.b.ins().store(mem(), n, vm, self.l.stack + self.l.vec_len);
    }

    fn reload_frame(&mut self) {
        let vm = self.b.use_var(self.vm_ptr);
        let start = self.b.ins().load(I64, mem(), vm, self.l.stack + self.l.vec_ptr);
        let offset = self.b.use_var(self.offset);
        let frame = self.b.ins().iadd(start, offset);
        self.b.def_var(self.frame, frame);
    }

    // ---- Words ----

    fn tag(&self, t: Ty) -> u32 {
        match t {
            Ty::Int | Ty::Num => self.l.num,
            Ty::Bool => self.l.boolean,
            Ty::Obj => self.l.obj,
            Ty::Undefined => self.l.undefined,
            Ty::Null => self.l.null,
            Ty::Any => u32::MAX,
        }
    }

    fn load_words(&mut self, slot: usize) -> (Value, Value) {
        let f = self.b.use_var(self.frame);
        let at = slot as i32 * 16;
        (self.b.ins().load(I64, own(), f, at), self.b.ins().load(I64, own(), f, at + 8))
    }

    fn store_words(&mut self, slot: usize, (a, b): (Value, Option<Value>)) {
        let f = self.b.use_var(self.frame);
        let at = slot as i32 * 16;
        self.b.ins().store(own(), a, f, at);
        if let Some(b) = b {
            self.b.ins().store(own(), b, f, at + 8);
        }
    }

    fn tag_of(&mut self, w: Value) -> Value {
        self.b.ins().ireduce(I32, w)
    }

    fn high(&mut self, w: Value) -> Value {
        let h = self.b.ins().ushr_imm(w, 32);
        self.b.ins().ireduce(I32, h)
    }

    /// A truth value only fills one byte.
    fn flag(&mut self, w: Value) -> Value {
        let v = self.high(w);
        self.b.ins().band_imm(v, 1)
    }

    fn with_tag(&mut self, tag: u32, v: Value) -> Value {
        let v = self.b.ins().uextend(I64, v);
        let v = self.b.ins().ishl_imm(v, 32);
        self.b.ins().bor_imm(v, i64::from(tag))
    }

    fn home(&self, i: usize) -> usize {
        self.locals.len() + i
    }

    /// Both words of a value; whoever has it keeps it.
    fn words(&mut self, v: V, home: usize) -> (Value, Option<Value>) {
        let l = self.l;
        match v {
            V::Const(_) | V::Int(_) | V::Num(_) => {
                let n = self.num(v);
                let bits = self.b.ins().bitcast(I64, mem_cast(), n);
                (self.b.ins().iconst(I64, i64::from(l.num)), Some(bits))
            }
            V::Bool(v) => (self.with_tag(l.boolean, v), None),
            V::Obj(v) => (self.with_tag(l.obj, v), None),
            V::Undefined => (self.b.ins().iconst(I64, i64::from(l.undefined)), None),
            V::Null => (self.b.ins().iconst(I64, i64::from(l.null)), None),
            V::Mem => {
                let (a, b) = self.load_words(home);
                (a, Some(b))
            }
            V::Local(i) => {
                let (a, b) = self.load_words(i as usize);
                (a, Some(b))
            }
            V::Shared(i) => {
                let at = std::ptr::from_ref(&self.linked.consts[i as usize]) as i64;
                let at = self.b.ins().iconst(I64, at);
                let a = self.b.ins().load(I64, mem(), at, 0);
                (a, Some(self.b.ins().load(I64, mem(), at, 8)))
            }
            V::Pair(a, b) => (a, Some(b)),
        }
    }

    /// Whether dropping or copying it means counting.
    fn is_counted(&mut self, w: Value) -> Value {
        let tag = self.tag_of(w);
        let a = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.text));
        let b = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.big));
        self.b.ins().bor(a, b)
    }

    fn when(&mut self, c: Value, f: impl FnOnce(&mut Self)) {
        let (yes, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(yes);
        self.b.ins().brif(c, yes, &[], on, &[]);
        self.b.switch_to_block(yes);
        f(self);
        self.b.ins().jump(on, &[]);
        self.b.switch_to_block(on);
    }

    /// One more owner.
    fn retain(&mut self, (a, b): (Value, Value)) {
        let c = self.is_counted(a);
        self.when(c, |s| {
            if s.l.flat.is_none() {
                s.call(Helper::Retain, &[a, b]);
                return;
            }
            let n = s.b.ins().load(I64, mem(), b, 0);
            let n = s.b.ins().iadd_imm(n, 1);
            s.b.ins().store(mem(), n, b, 0);
        });
    }

    /// One owner less.
    fn let_go(&mut self, (a, b): (Value, Value)) {
        let c = self.is_counted(a);
        self.when(c, |s| {
            if s.l.flat.is_none() {
                s.call(Helper::Release, &[a, b]);
                return;
            }
            let n = s.b.ins().load(I64, mem(), b, 0);
            let last = s.b.ins().icmp_imm(IntCC::Equal, n, 1);
            let (gone, more, on) = (s.b.create_block(), s.b.create_block(), s.b.create_block());
            s.b.set_cold_block(gone);
            s.b.ins().brif(last, gone, &[], more, &[]);
            s.b.switch_to_block(gone);
            s.call(Helper::Release, &[a, b]);
            s.b.ins().jump(on, &[]);
            s.b.switch_to_block(more);
            let n = s.b.ins().iadd_imm(n, -1);
            s.b.ins().store(mem(), n, b, 0);
            s.b.ins().jump(on, &[]);
            s.b.switch_to_block(on);
        });
    }

    /// The length of any text.
    fn text_length(&mut self, a: Value, b: Value) -> Value {
        let (odd, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(odd);
        let out = self.b.append_block_param(on, I64);
        match self.flat_text(b, odd) {
            Some((n, _)) => self.b.ins().jump(on, &[n.into()]),
            None => self.b.ins().jump(odd, &[]),
        };
        self.b.switch_to_block(odd);
        let n = self.call(Helper::TextLen, &[a, b]);
        self.b.ins().jump(on, &[n.into()]);
        self.b.switch_to_block(on);
        out
    }

    /// `===` with a text from the source.
    fn same_as_known(&mut self, i: u32, (a, b): (Value, Value)) -> Value {
        let (on, compare) = (self.b.create_block(), self.b.create_block());
        let out = self.b.append_block_param(on, I8);
        let known = self.words(V::Shared(i), 0);
        let kb = known.1.unwrap_or(known.0);
        let tag = self.tag_of(a);
        let is_text = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.text));
        let no = self.b.ins().iconst(I8, 0);
        let yes = self.b.ins().iconst(I8, 1);
        let text = self.b.create_block();
        self.b.ins().brif(is_text, text, &[], on, &[no.into()]);
        self.b.switch_to_block(text);
        let same = self.b.ins().icmp(IntCC::Equal, b, kb);
        let other = self.b.create_block();
        self.b.ins().brif(same, on, &[yes.into()], other, &[]);
        self.b.switch_to_block(other);
        if let Js::Str(s) = &self.linked.consts[i as usize]
            && s.is_latin()
            && let Some((n, _)) = self.flat_text(b, compare)
        {
            let fits = self.b.ins().icmp_imm(IntCC::Equal, n, s.len() as i64);
            self.b.ins().brif(fits, compare, &[], on, &[no.into()]);
        } else {
            self.b.ins().jump(compare, &[]);
        }
        self.b.switch_to_block(compare);
        let r = self.call(Helper::Same, &[a, b, known.0, kb]);
        let r = self.b.ins().ireduce(I8, r);
        self.b.ins().jump(on, &[r.into()]);
        self.b.switch_to_block(on);
        out
    }

    /// The length and first character of a text, if it has one byte for each
    /// character. `slow` for others.
    fn flat_text(&mut self, b: Value, slow: Block) -> Option<(Value, Value)> {
        let t = self.l.flat?;
        let kind = self.b.ins().load(I32, mem(), b, t.kind);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(t.mark as i32));
        self.or_else(ok, slow);
        Some((self.b.ins().load(I64, mem(), b, t.len), self.b.ins().load(I64, mem(), b, t.ptr)))
    }

    fn release(&mut self, slot: usize) {
        let (a, b) = self.load_words(slot);
        self.let_go((a, b));
    }

    /// Brings a value on the stack to its usual place.
    fn settle(&mut self, i: usize) {
        let v = self.stack[i];
        if v == V::Mem {
            return;
        }
        let home = self.home(i);
        let w = self.words(v, home);
        self.store_words(home, w);
        if let (V::Local(_) | V::Shared(_) | V::Pair(..), (a, Some(b))) = (v, w) {
            self.retain((a, b));
        }
        if v.ty() == Ty::Any {
            self.stack[i] = V::Mem;
        }
    }

    /// Brings a variable to its usual place.
    fn sync(&mut self, i: usize) {
        let l = self.locals[i];
        if l.synced || l.v == V::Mem {
            return;
        }
        let w = self.words(l.v, i);
        self.store_words(i, w);
        self.locals[i].synced = true;
    }

    fn settle_all(&mut self) {
        (0..self.locals.len()).for_each(|i| self.sync(i));
        (0..self.stack.len()).for_each(|i| self.settle(i));
    }

    // ---- Numbers ----

    fn int(&mut self, v: V) -> Value {
        match v {
            V::Const(n) => self.b.ins().iconst(I32, i64::from(n)),
            V::Int(v) | V::Bool(v) | V::Obj(v) => v,
            _ => self.b.ins().iconst(I32, 0),
        }
    }

    fn num(&mut self, v: V) -> Value {
        match v {
            V::Const(n) => self.b.ins().f64const(f64::from(n)),
            V::Int(v) => self.b.ins().fcvt_from_sint(F64, v),
            V::Num(v) => v,
            _ => self.b.ins().f64const(f64::NAN),
        }
    }

    /// The whole number, and whether it is the same. `-0` is not.
    fn exact_int(&mut self, f: Value) -> (Value, Value) {
        let i = self.b.ins().fcvt_to_sint_sat(I32, f);
        let back = self.b.ins().fcvt_from_sint(F64, i);
        let (a, b) = (self.b.ins().bitcast(I64, mem_cast(), f), self.b.ins().bitcast(I64, mem_cast(), back));
        (i, self.b.ins().icmp(IntCC::Equal, a, b))
    }

    /// As the operators for bits see it.
    fn wrap(&mut self, v: V) -> Value {
        let V::Num(f) = v else { return self.int(v) };
        let i = self.b.ins().fcvt_to_sint_sat(I64, f);
        let (slow, on) = (self.b.create_block(), self.b.create_block());
        let out = self.b.append_block_param(on, I32);
        self.b.set_cold_block(slow);
        // Beyond these, only the exact way gives the right bits.
        let shifted = self.b.ins().iadd_imm(i, 1 << 62);
        let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, shifted, 0);
        let low = self.b.ins().ireduce(I32, i);
        self.b.ins().brif(ok, on, &[low.into()], slow, &[]);
        self.b.switch_to_block(slow);
        let r = self.call(Helper::Wrap, &[f]);
        let r = self.b.ins().ireduce(I32, r);
        self.b.ins().jump(on, &[r.into()]);
        self.b.switch_to_block(on);
        out
    }

    /// Makes a number of the value `i` places below the top, if the
    /// interpreter has only seen numbers here.
    fn number_at(&mut self, i: usize) {
        let i = self.stack.len() - 1 - i;
        let v = self.stack[i];
        if v.is_number() {
            return;
        }
        let home = self.home(i);
        let (a, b) = self.words(v, home);
        let tag = self.tag_of(a);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.num));
        self.guard(ok);
        self.stack[i] = match b {
            Some(b) => V::Num(self.b.ins().bitcast(F64, mem_cast(), b)),
            None => V::Num(self.b.ins().f64const(f64::NAN)),
        };
    }

    fn note(&self) -> u8 {
        (self.seen)(self.pc)
    }

    /// Two numbers from the top of the stack, or nothing if they are not
    /// always numbers.
    fn two(&mut self) -> Option<(V, V)> {
        let n = self.stack.len();
        let plain = |v: V| v.is_number() || v.ty() == Ty::Any;
        if self.note() & seen::OTHER != 0 || !plain(self.stack[n - 1]) || !plain(self.stack[n - 2]) {
            return None;
        }
        self.number_at(1);
        self.number_at(0);
        let b = self.stack.pop()?;
        let a = self.stack.pop()?;
        Some((a, b))
    }

    fn both_whole(a: V, b: V) -> bool {
        a.ty() == Ty::Int && b.ty() == Ty::Int
    }

    fn arithmetic(&mut self, op: Op) -> Option<V> {
        let state = self.stack.clone();
        let (a, b) = self.two()?;
        let wide = self.note() & seen::WIDE != 0;
        if Self::both_whole(a, b) && !wide && matches!(op, Op::Add | Op::Sub | Op::Mul) {
            let after = std::mem::replace(&mut self.stack, state);
            let (x, y) = (self.int(a), self.int(b));
            let (r, over) = match op {
                Op::Add => self.b.ins().sadd_overflow(x, y),
                Op::Sub => self.b.ins().ssub_overflow(x, y),
                _ => self.b.ins().smul_overflow(x, y),
            };
            let mut bad = over;
            let is_positive = |v: V| matches!(v, V::Const(c) if c > 0);
            if op == Op::Mul && !is_positive(a) && !is_positive(b) {
                // Zero may be negative.
                let zero = self.b.ins().icmp_imm(IntCC::Equal, r, 0);
                let sign = self.b.ins().bor(x, y);
                let minus = self.b.ins().icmp_imm(IntCC::SignedLessThan, sign, 0);
                let odd = self.b.ins().band(zero, minus);
                bad = self.b.ins().bor(bad, odd);
            }
            let e = self.exit(self.pc, WRONG);
            let next = self.b.create_block();
            self.b.ins().brif(bad, e, &[], next, &[]);
            self.b.switch_to_block(next);
            self.stack = after;
            return Some(V::Int(r));
        }
        if op == Op::Rem {
            if let (V::Int(x), V::Const(c)) = (a, b)
                && c > 0
                && !wide
            {
                let after = std::mem::replace(&mut self.stack, state);
                let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, x, 0);
                self.guard(ok);
                self.stack = after;
                return Some(V::Int(self.b.ins().urem_imm(x, i64::from(c))));
            }
            let (x, y) = (self.num(a), self.num(b));
            return Some(V::Num(self.call(Helper::Rem, &[x, y])));
        }
        let (x, y) = (self.num(a), self.num(b));
        Some(V::Num(match op {
            Op::Add => self.b.ins().fadd(x, y),
            Op::Sub => self.b.ins().fsub(x, y),
            Op::Mul => self.b.ins().fmul(x, y),
            Op::Div => self.b.ins().fdiv(x, y),
            _ => self.call(Helper::Pow, &[x, y]),
        }))
    }

    fn bits(&mut self, op: Op) -> Option<V> {
        let (a, b) = self.two()?;
        let (x, y) = (self.wrap(a), self.wrap(b));
        Some(V::Int(match op {
            Op::BitAnd => self.b.ins().band(x, y),
            Op::BitOr if b == V::Const(0) => x,
            Op::BitOr => self.b.ins().bor(x, y),
            Op::BitXor => self.b.ins().bxor(x, y),
            Op::Shl => self.b.ins().ishl(x, y),
            Op::Shr => self.b.ins().sshr(x, y),
            _ => {
                if let V::Const(c) = b
                    && c & 31 > 0
                {
                    return Some(V::Int(self.b.ins().ushr_imm(x, i64::from(c & 31))));
                }
                let r = self.b.ins().ushr(x, y);
                let r = self.b.ins().uextend(I64, r);
                return Some(V::Num(self.b.ins().fcvt_from_sint(F64, r)));
            }
        }))
    }

    /// A comparison of the two on top, as a condition.
    fn compare(&mut self, op: Op) -> Option<Value> {
        use FloatCC as F;
        use IntCC as I;
        let (i, f) = match op {
            Op::Lt | Op::UnlessLt(_) => (I::SignedLessThan, F::LessThan),
            Op::Le | Op::UnlessLe(_) => (I::SignedLessThanOrEqual, F::LessThanOrEqual),
            Op::Gt | Op::UnlessGt(_) => (I::SignedGreaterThan, F::GreaterThan),
            _ => (I::SignedGreaterThanOrEqual, F::GreaterThanOrEqual),
        };
        let (a, b) = self.two()?;
        if let (V::Int(x), V::Const(c)) = (a, b) {
            return Some(self.b.ins().icmp_imm(i, x, i64::from(c)));
        }
        if Self::both_whole(a, b) {
            let (x, y) = (self.int(a), self.int(b));
            return Some(self.b.ins().icmp(i, x, y));
        }
        let (x, y) = (self.num(a), self.num(b));
        Some(self.b.ins().fcmp(f, x, y))
    }

    /// `===` of the two on top, which it takes away.
    fn same(&mut self) -> Value {
        let n = self.stack.len();
        let (a, b) = (self.stack[n - 2], self.stack[n - 1]);
        let (ta, tb) = (a.ty(), b.ty());
        let r = if Self::both_whole(a, b) {
            let (x, y) = (self.int(a), self.int(b));
            self.b.ins().icmp(IntCC::Equal, x, y)
        } else if a.is_number() && b.is_number() {
            let (x, y) = (self.num(a), self.num(b));
            self.b.ins().fcmp(FloatCC::Equal, x, y)
        } else if ta != Ty::Any && tb != Ty::Any {
            match (a, b) {
                (V::Obj(x), V::Obj(y)) | (V::Bool(x), V::Bool(y)) => self.b.ins().icmp(IntCC::Equal, x, y),
                _ => self.b.ins().iconst(I8, i64::from(ta == tb)),
            }
        } else if let (V::Shared(i), v, at) | (v, V::Shared(i), at) =
            if matches!(b, V::Shared(_)) { (a, b, n - 2) } else { (a, b, n - 1) }
            && matches!(self.linked.consts[i as usize], Js::Str(_))
        {
            let home = self.home(at);
            let (x, y) = self.words(v, home);
            // Whatever has no second word is no text.
            self.same_as_known(i, (x, y.unwrap_or(x)))
        } else {
            let (wa, wb) = (self.words(a, self.home(n - 2)), self.words(b, self.home(n - 1)));
            if ta == Ty::Any && tb == Ty::Any || a.is_number() || b.is_number() {
                let zero = self.b.ins().iconst(I64, 0);
                let args = [wa.0, wa.1.unwrap_or(zero), wb.0, wb.1.unwrap_or(zero)];
                let r = self.call(Helper::Same, &args);
                self.b.ins().ireduce(I8, r)
            } else if matches!(ta, Ty::Undefined | Ty::Null) || matches!(tb, Ty::Undefined | Ty::Null) {
                let (x, y) = (self.tag_of(wa.0), self.tag_of(wb.0));
                self.b.ins().icmp(IntCC::Equal, x, y)
            } else if ta == Ty::Obj || tb == Ty::Obj {
                self.b.ins().icmp(IntCC::Equal, wa.0, wb.0)
            } else {
                let zero = self.b.ins().iconst(I64, 0);
                let args = [wa.0, wa.1.unwrap_or(zero), wb.0, wb.1.unwrap_or(zero)];
                let r = self.call(Helper::Same, &args);
                self.b.ins().ireduce(I8, r)
            }
        };
        self.drop_top();
        self.drop_top();
        r
    }

    fn truthy(&mut self, i: usize) -> Value {
        match self.stack[i] {
            V::Const(n) => self.b.ins().iconst(I8, i64::from(n != 0)),
            V::Int(v) => self.b.ins().icmp_imm(IntCC::NotEqual, v, 0),
            V::Bool(v) => self.b.ins().icmp_imm(IntCC::NotEqual, v, 0),
            V::Num(v) => {
                let zero = self.b.ins().f64const(0.0);
                self.b.ins().fcmp(FloatCC::OrderedNotEqual, v, zero)
            }
            V::Obj(_) => self.b.ins().iconst(I8, 1),
            V::Undefined | V::Null => self.b.ins().iconst(I8, 0),
            v => {
                let home = self.home(i);
                let (a, b) = self.words(v, home);
                let zero = self.b.ins().iconst(I64, 0);
                let r = self.call(Helper::Truthy, &[a, b.unwrap_or(zero)]);
                self.b.ins().ireduce(I8, r)
            }
        }
    }

    // ---- The stack ----

    fn push(&mut self, v: V) {
        self.stack.push(v);
    }

    /// Takes the top away and forgets it.
    fn drop_top(&mut self) {
        let i = self.stack.len() - 1;
        if self.stack[i] == V::Mem {
            let home = self.home(i);
            self.release(home);
        }
        self.stack.pop();
    }

    /// Moves a value on the stack to another place there.
    fn relocate(&mut self, v: V, from: usize, to: usize) -> V {
        if v == V::Mem && from != to {
            let (a, b) = self.load_words(self.home(from));
            self.store_words(self.home(to), (a, Some(b)));
        }
        v
    }

    /// The top becomes the value of a variable.
    fn assign(&mut self, i: u32) {
        let i = i as usize;
        let top = self.stack.len() - 1;
        for j in 0..top {
            if self.stack[j] == V::Local(i as u32) {
                self.settle(j);
            }
        }
        let v = self.stack[top];
        if v == V::Local(i as u32) {
            self.stack.pop();
            return;
        }
        let boxed = v.ty() == Ty::Any;
        let home = self.home(top);
        let w = if boxed || self.locals[i].v == V::Mem { Some(self.words(v, home)) } else { None };
        if let (true, Some((a, Some(b)))) = (boxed && v != V::Mem, w) {
            self.retain((a, b));
        }
        if self.locals[i].v == V::Mem {
            self.release(i);
        }
        if let Some(w) = w {
            self.store_words(i, w);
        }
        self.locals[i] = Var { v: if boxed { V::Mem } else { v }, synced: w.is_some() };
        self.stack.pop();
    }

    /// Something else has changed this variable in memory.
    fn forget(&mut self, i: u32) {
        self.locals[i as usize] = Var { v: V::Mem, synced: true };
    }

    // ---- Calls ----

    fn signature(&mut self, h: Helper) -> SigRef {
        let (args, result) = h.signature();
        if let Some((_, s)) = self.sigs.iter().find(|s| s.0 == h as usize) {
            return *s;
        }
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend(args.iter().map(|t| AbiParam::new(*t)));
        sig.returns.extend(result.map(AbiParam::new));
        let r = self.b.import_signature(sig);
        self.sigs.push((h as usize, r));
        r
    }

    /// Calls a helper that neither throws nor makes anything.
    fn call(&mut self, h: Helper, args: &[Value]) -> Value {
        let sig = self.signature(h);
        let f = self.b.ins().iconst(I64, h.address() as i64);
        let i = self.b.ins().call_indirect(sig, f, args);
        self.b.inst_results(i).first().copied().unwrap_or(args[0])
    }

    /// Calls a helper that may do anything. Everything is in its usual place.
    fn heavy(&mut self, h: Helper, n: usize) {
        self.settle_all();
        self.store_height();
        let vm = self.b.use_var(self.vm_ptr);
        let pc = self.b.ins().iconst(I64, self.pc as i64);
        let n = self.b.ins().iconst(I64, n as i64);
        let r = self.call(h, &[vm, pc, n]);
        self.fail_if(r);
        self.reload_frame();
    }

    /// Leaves with what a helper has said, unless that is nothing.
    fn fail_if(&mut self, r: Value) {
        let error = match self.error {
            Some(b) => b,
            None => {
                let b = self.b.create_block();
                self.b.set_cold_block(b);
                self.b.append_block_param(b, I64);
                self.error = Some(b);
                b
            }
        };
        let next = self.b.create_block();
        self.b.ins().brif(r, error, &[r.into()], next, &[]);
        self.b.switch_to_block(next);
    }

    /// The same after a guess was wrong that may be right again later.
    fn miss(&mut self, taken: usize, n: usize) {
        self.heavy(Helper::Miss, 0);
        self.after_step(taken, n);
    }

    /// Lets the interpreter do this one, which leaves `n` values in place of
    /// the `taken` ones on top.
    fn step(&mut self, taken: usize, n: usize) {
        if self.log {
            let site = match self.ops[self.pc] {
                Op::GetProp(i) | Op::DefineProp(i) => Some(self.linked.places[i as usize].site.get()),
                Op::GetLocalProp(_, i) => Some(self.linked.places[i as usize].site.get()),
                _ => None,
            };
            eprintln!(
                "  {}: {:?} seen {:#x} {site:?} {}",
                self.pc,
                self.ops[self.pc],
                self.note(),
                self.vm.heap.generation
            );
        }
        self.heavy(Helper::Step, 0);
        self.after_step(taken, n);
    }

    fn after_step(&mut self, taken: usize, n: usize) {
        self.stack.truncate(self.stack.len() - taken);
        self.stack.extend(std::iter::repeat_n(V::Mem, n));
    }

    /// The result on top, as what it mostly is.
    fn expect(&mut self) {
        let i = self.stack.len() - 1;
        let Some(t) = seen::one(self.note()) else { return };
        let home = self.home(i);
        let (a, b) = self.load_words(home);
        let tag = self.tag_of(a);
        let want = i64::from(self.tag(t));
        let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, want);
        let e = self.exit(self.pc + 1, WRONG);
        self.or_else(ok, e);
        self.stack[i] = self.unpack(t, a, b);
    }

    fn unpack(&mut self, t: Ty, a: Value, b: Value) -> V {
        match t {
            Ty::Num | Ty::Int => V::Num(self.b.ins().bitcast(F64, mem_cast(), b)),
            Ty::Bool => V::Bool(self.flag(a)),
            Ty::Obj => V::Obj(self.high(a)),
            Ty::Undefined => V::Undefined,
            Ty::Null => V::Null,
            Ty::Any => V::Pair(a, b),
        }
    }

    /// Takes a value that `fast` reads, or lets the interpreter do it if that
    /// jumps to the block it is given. The result is on top afterwards.
    fn read(&mut self, taken: usize, fast: impl FnOnce(&mut Self, Block) -> (Value, Value)) {
        // The interpreter may need these in memory, which must not depend on
        // which way was taken.
        let n = self.stack.len();
        for i in 0..n - taken {
            if self.stack[i].ty() == Ty::Any {
                self.settle(i);
            }
        }
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let (a, b) = fast(self, slow);
        let t = seen::one(self.note());
        let ty = match t {
            Some(t) => {
                let tag = self.tag_of(a);
                let want = i64::from(self.tag(t));
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, want);
                self.or_else(ok, slow);
                t
            }
            None => Ty::Any,
        };
        // What was used is gone; the result takes its place.
        let at = n - taken;
        if ty == Ty::Any {
            // The operands may still own what the result belongs to.
            self.retain((a, b));
        }
        for i in (at..n).rev() {
            if self.stack[i] == V::Mem {
                let home = self.home(i);
                self.release(home);
            }
        }
        self.stack.truncate(at);
        let v = self.unpack(ty, a, b);
        let home = self.home(at);
        let v = if ty == Ty::Any {
            self.store_words(home, (a, Some(b)));
            V::Mem
        } else {
            v
        };
        let out = match v {
            V::Num(v) => Some((self.b.append_block_param(done, F64), v)),
            V::Bool(v) | V::Obj(v) => Some((self.b.append_block_param(done, I32), v)),
            _ => None,
        };
        let args: Vec<_> = out.iter().map(|o| o.1.into()).collect();
        self.b.ins().jump(done, &args);
        let after = (self.locals.clone(), self.stack.clone());

        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            self.miss(taken, 1);
            self.expect();
            let i = self.stack.len() - 1;
            let args: Vec<_> = match self.stack[i] {
                V::Num(v) | V::Bool(v) | V::Obj(v) => vec![v.into()],
                _ => Vec::new(),
            };
            self.b.ins().jump(done, &args);
        }

        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
        self.stack.push(match (v, out) {
            (V::Num(_), Some((p, _))) => V::Num(p),
            (V::Bool(_), Some((p, _))) => V::Bool(p),
            (V::Obj(_), Some((p, _))) => V::Obj(p),
            (v, _) => v,
        });
    }

    // ---- Objects ----

    /// The address of an object.
    fn object(&mut self, o: Value) -> Value {
        // They never move.
        let all = self.b.ins().iconst(I64, self.vm.heap.places().0 as i64);
        let i = self.b.ins().uextend(I64, o);
        let at = self.b.ins().imul_imm(i, self.l.object_size);
        self.b.ins().iadd(all, at)
    }

    /// The number of the object that a value is, or `slow`.
    fn as_object(&mut self, v: V, home: usize, slow: Block) -> Option<Value> {
        if let V::Obj(o) = v {
            return Some(o);
        }
        if v.ty() != Ty::Any {
            return None;
        }
        let (a, _) = self.words(v, home);
        let tag = self.tag_of(a);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.obj));
        self.or_else(ok, slow);
        Some(self.high(a))
    }

    fn site(&self, i: u32) -> Option<Site> {
        let s = self.linked.places[i as usize].site.get();
        let heap = &self.vm.heap;
        // Where nothing was found, or something was only added, that is not
        // the number of an object.
        let is_there = s.holder == u32::MAX || s.slot == MISSING || heap.is_live(Obj(s.holder));
        (heap.is_shape(s.shape) && is_there).then_some(s)
    }

    fn check_shape(&mut self, at: Value, shape: u32, slow: Block) {
        let s = self.b.ins().load(I32, mem(), at, self.l.shape);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, s, i64::from(shape as i32));
        self.or_else(ok, slow);
        self.shapes_used.push(shape);
    }

    /// Reads the property that a place in the code is about.
    fn property(&mut self, v: V, home: usize, i: u32, slow: Block) -> (Value, Value) {
        let l = self.l;
        let dead = |s: &mut Self| {
            // Nothing is known: only the slow way.
            s.b.ins().jump(slow, &[]);
            let b = s.b.create_block();
            s.b.switch_to_block(b);
            let z = s.b.ins().iconst(I64, 0);
            (z, z)
        };
        let is_length = self.linked.places[i as usize].key == k::LENGTH;
        let site = self.site(i);
        let of_text = self.note() & seen::TYPED != 0 && v.ty() == Ty::Any;
        if of_text && (is_length || site.is_some_and(|s| s.holder == u32::MAX)) {
            let (a, b) = self.words(v, home);
            let tag = self.tag_of(a);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(l.text));
            self.or_else(ok, slow);
            if is_length {
                let b = b.unwrap_or(a);
                let n = self.text_length(a, b);
                let n = self.b.ins().fcvt_from_sint(F64, n);
                let bits = self.b.ins().bitcast(I64, mem_cast(), n);
                return (self.b.ins().iconst(I64, i64::from(l.num)), bits);
            }
            // A method, from the prototype of all texts.
            let proto = self.vm.proto(crate::realm::Proto::String);
            let proto = self.b.ins().iconst(I32, i64::from(proto.0 as i32));
            return self.property_of(proto, site, slow);
        }
        let in_dictionary = self.linked.places[i as usize].site.get().shape == DICTIONARY;
        if site.is_none() && !in_dictionary && !(is_length && self.note() == seen::NUM) {
            return dead(self);
        }
        let Some(o) = self.as_object(v, home, slow) else { return dead(self) };
        if in_dictionary {
            return self.entry(o, i, slow);
        }
        self.property_of(o, site, slow)
    }

    /// Reads a property of a certain object that has a dictionary.
    fn entry(&mut self, o: Value, i: u32, slow: Block) -> (Value, Value) {
        let site = self.linked.places[i as usize].site.get();
        let ok = self.b.ins().icmp_imm(IntCC::Equal, o, i64::from(site.holder as i32));
        self.or_else(ok, slow);
        // The caller checks for the one type there was so far, which an empty
        // entry does not have.
        if let (Some([dictionary, entries, size, key, value]), Some(_)) = (self.l.dictionary, seen::one(self.note())) {
            let l = self.l;
            let at = self.object(o);
            let d = self.b.ins().load(I64, mem(), at, dictionary);
            self.or_else(d, slow);
            let n = self.b.ins().load(I64, mem(), d, entries + l.vec_len);
            let ok = self.b.ins().icmp_imm(IntCC::UnsignedGreaterThan, n, i64::from(site.slot));
            self.or_else(ok, slow);
            let all = self.b.ins().load(I64, mem(), d, entries + l.vec_ptr);
            let at = self.b.ins().iadd_imm(all, i64::from(site.slot) * i64::from(size));
            let have = self.b.ins().load(I32, mem(), at, key);
            let want = self.linked.places[i as usize].key.number();
            let ok = self.b.ins().icmp_imm(IntCC::Equal, have, i64::from(want as i32));
            self.or_else(ok, slow);
            return (self.b.ins().load(I64, mem(), at, value), self.b.ins().load(I64, mem(), at, value + 8));
        }
        let vm = self.b.use_var(self.vm_ptr);
        let o = self.b.ins().uextend(I64, o);
        let key = self.b.ins().iconst(I64, i64::from(self.linked.places[i as usize].key.number()));
        let slot = self.b.ins().iconst(I64, i64::from(site.slot));
        let at = self.call(Helper::Entry, &[vm, o, key, slot]);
        self.or_else(at, slow);
        (self.b.ins().load(I64, mem(), at, 0), self.b.ins().load(I64, mem(), at, 8))
    }

    /// Reads a property of an object, or the length of a list if nothing
    /// else is known.
    fn property_of(&mut self, o: Value, site: Option<Site>, slow: Block) -> (Value, Value) {
        let l = self.l;
        let at = self.object(o);
        let Some(site) = site else {
            // The length of a list.
            let kind = self.b.ins().uload8(I32, mem(), at, l.kind);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.array));
            self.or_else(ok, slow);
            let n = self.b.ins().load(I64, mem(), at, l.kind + l.list + l.vec_len);
            let n = self.b.ins().fcvt_from_sint(F64, n);
            let bits = self.b.ins().bitcast(I64, mem_cast(), n);
            return (self.b.ins().iconst(I64, i64::from(l.num)), bits);
        };
        self.check_shape(at, site.shape, slow);
        let current = (site.holder != u32::MAX && site.slot != MISSING).then(|| self.vm.heap.get(Obj(site.holder)));
        let (mut quick, mut field) = (None, None);
        let getter = match current.and_then(|o| o.slots.get(site.slot as usize)) {
            Some(v @ Js::Accessor(Some(f), _)) if self.quick(f.obj()).is_some() => {
                quick = self.quick(f.obj());
                self.objects_used.push(f.obj());
                Some(super::words::<Js, 2>(v)[0])
            }
            Some(v @ Js::Accessor(Some(f), _)) if self.field(f.obj(), site.shape).is_some() => {
                field = self.field(f.obj(), site.shape);
                self.objects_used.push(f.obj());
                Some(super::words::<Js, 2>(v)[0])
            }
            Some(v @ Js::Accessor(Some(f), _)) if matches!(self.vm.known.get(&f.obj()), Some(Known::TypedLen)) => {
                self.objects_used.push(f.obj());
                Some(super::words::<Js, 2>(v)[0])
            }
            _ => None,
        };
        let holder = if site.holder == u32::MAX {
            at
        } else {
            let vm = self.b.use_var(self.vm_ptr);
            let e = self.b.ins().load(I32, mem(), vm, l.epoch);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, e, i64::from(site.epoch as i32));
            self.or_else(ok, slow);
            let h = self.b.ins().iconst(I32, i64::from(site.holder as i32));
            if site.slot == MISSING { at } else { self.object(h) }
        };
        if site.slot == MISSING {
            let u = self.b.ins().iconst(I64, i64::from(l.undefined));
            return (u, u);
        }
        let slots = self.slots_of(holder);
        let n = site.slot as i32 * 16;
        let (a, b) = (self.b.ins().load(I64, mem(), slots, n), self.b.ins().load(I64, mem(), slots, n + 8));
        if let Some(want) = getter {
            let ok = self.b.ins().icmp_imm(IntCC::Equal, a, want as i64);
            self.or_else(ok, slow);
            if let Some((slot, key)) = field {
                // First the object that has it, then the value there.
                let slots = self.slots_of(at);
                let a = self.b.ins().load(I64, mem(), slots, slot * 16);
                let tag = self.tag_of(a);
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(l.obj));
                self.or_else(ok, slow);
                let inner = self.high(a);
                let inner = self.b.ins().uextend(I64, inner);
                let vm = self.b.use_var(self.vm_ptr);
                let key = self.b.ins().iconst(I64, i64::from(key.number()));
                let at = self.call(Helper::Place, &[vm, inner, key]);
                self.or_else(at, slow);
                let (a, b) = (self.b.ins().load(I64, mem(), at, 0), self.b.ins().load(I64, mem(), at, 8));
                let tag = self.tag_of(a);
                let ok = self.b.ins().icmp_imm(IntCC::UnsignedGreaterThan, tag, 1);
                self.or_else(ok, slow);
                return (a, b);
            }
            if let Some(q) = quick {
                let vm = self.b.use_var(self.vm_ptr);
                let o = self.b.ins().uextend(I64, o);
                let q = self.b.ins().iconst(I64, q as usize as i64);
                let ok = self.call(Helper::Quick, &[vm, o, q]);
                self.or_else(ok, slow);
                let at = l.result;
                return (self.b.ins().load(I64, mem(), vm, at), self.b.ins().load(I64, mem(), vm, at + 8));
            }
            let kind = self.b.ins().uload8(I32, mem(), at, l.kind);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.typed));
            self.or_else(ok, slow);
            let view = self.b.ins().load(I64, mem(), at, l.kind + l.boxed);
            let n = self.b.ins().load(I64, mem(), view, l.typed_length);
            // Zero can also mean that the length has to be computed, and the
            // buffer may be gone.
            let ok = self.b.ins().icmp_imm(IntCC::NotEqual, n, 0);
            self.or_else(ok, slow);
            let buffer = self.b.ins().load(I32, mem(), view, l.typed_buffer);
            let buffer = self.object(buffer);
            let have = self.b.ins().load(I64, mem(), buffer, l.kind + l.list + l.vec_len);
            let ok = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, n, have);
            self.or_else(ok, slow);
            let n = self.b.ins().fcvt_from_sint(F64, n);
            let bits = self.b.ins().bitcast(I64, mem_cast(), n);
            return (self.b.ins().iconst(I64, i64::from(l.num)), bits);
        }
        if seen::one(self.note()).is_none() {
            // Getters have the two smallest tags.
            let tag = self.tag_of(a);
            let ok = self.b.ins().icmp_imm(IntCC::UnsignedGreaterThan, tag, 1);
            self.or_else(ok, slow);
        }
        (a, b)
    }

    fn get_global(&mut self, i: u32) {
        let site = self.linked.places[i as usize].site.get();
        if site.shape == LEXICAL {
            let id = self.b.ins().iconst(I32, i64::from(site.holder as i32));
            return self.get_shared(|s| s.shared(id));
        }
        let global = self.vm.global.0 as i32;
        if site.shape == DICTIONARY {
            self.read(0, |s, slow| {
                let o = s.b.ins().iconst(I32, i64::from(global));
                s.entry(o, i, slow)
            });
            return;
        }
        if self.site(i).is_none() {
            self.step(0, 1);
            self.expect();
            return;
        }
        self.read(0, |s, slow| {
            let o = s.b.ins().iconst(I32, i64::from(global));
            let site = s.site(i);
            s.property_of(o, site, slow)
        });
    }

    /// A property that is added to the object on the stack below the value.
    fn define_prop(&mut self, i: u32) {
        let n = self.stack.len();
        let (o, v) = (self.stack[n - 2], self.stack[n - 1]);
        let (Some(site), true) = (self.site_to_write(i), matches!(o.ty(), Ty::Any | Ty::Obj)) else {
            self.step(2, 1);
            return;
        };
        self.quiet_below(2);
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let (home_o, home_v) = (self.home(n - 2), self.home(n - 1));
        let x = self.as_object(o, home_o, slow).unwrap_or_else(|| unreachable!("checked"));
        self.add_slot(x, site, v, home_v, slow);
        self.drop_top();
        self.b.ins().jump(done, &[]);
        let after = (self.locals.clone(), self.stack.clone());
        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        self.miss(2, 1);
        if let V::Obj(_) = o {
            self.stack[n - 2] = o;
        }
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
    }

    /// The same for writing, where an object may get another shape.
    fn site_to_write(&self, i: u32) -> Option<Site> {
        let s = self.linked.places[i as usize].site.get();
        let heap = &self.vm.heap;
        (heap.is_shape(s.shape) && (s.holder == u32::MAX || heap.is_shape(s.holder))).then_some(s)
    }

    /// Where the properties of the object at `at` are.
    fn slots_of(&mut self, at: Value) -> Value {
        let from = self.l.slots;
        let room = self.b.ins().load(I32, mem(), at, from + Slots::ROOM as i32);
        let is_near = self.b.ins().icmp_imm(IntCC::UnsignedLessThanOrEqual, room, NEAR as i64);
        let near = self.b.ins().iadd_imm(at, i64::from(from) + Slots::DATA as i64);
        let far = self.b.ins().load(I64, mem(), at, from + Slots::DATA as i32);
        self.b.ins().select(is_near, near, far)
    }

    /// Adds a property to an object of a certain shape.
    fn add_slot(&mut self, o: Value, site: Site, v: V, home_v: usize, slow: Block) {
        let at = self.object(o);
        self.check_shape(at, site.shape, slow);
        self.shapes_used.push(site.holder);
        let (a, b) = self.words(v, home_v);
        let zero = self.b.ins().iconst(I64, 0);
        let vm = self.b.use_var(self.vm_ptr);
        // There is mostly room for it already.
        let (more, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(more);
        if !self.vm.heap.is_unique(site.shape) && site.shape != site.holder {
            let l = self.l;
            let extensible = self.b.ins().uload8(I32, mem(), at, l.extensible);
            let ok = self.b.ins().icmp_imm(IntCC::NotEqual, extensible, 0);
            self.or_else(ok, more);
            let n = self.b.ins().load(I32, mem(), at, l.slots + Slots::LEN as i32);
            let room = self.b.ins().load(I32, mem(), at, l.slots + Slots::ROOM as i32);
            let ok = self.b.ins().icmp(IntCC::UnsignedLessThan, n, room);
            self.or_else(ok, more);
            if let (Ty::Any, Some(b)) = (v.ty(), b) {
                self.retain((a, b));
            }
            let slots = self.slots_of(at);
            let i = self.b.ins().uextend(I64, n);
            let i = self.b.ins().ishl_imm(i, 4);
            let to = self.b.ins().iadd(slots, i);
            self.b.ins().store(mem(), a, to, 0);
            if let Some(b) = b {
                self.b.ins().store(mem(), b, to, 8);
            }
            let n = self.b.ins().iadd_imm(n, 1);
            self.b.ins().store(mem(), n, at, l.slots + Slots::LEN as i32);
            let shape = self.b.ins().iconst(I32, i64::from(site.holder));
            self.b.ins().store(mem(), shape, at, l.shape);
            self.tell_changed(v, at, l.age);
            self.b.ins().jump(done, &[]);
        } else {
            self.b.ins().jump(more, &[]);
        }
        self.b.switch_to_block(more);
        let shape = self.b.ins().iconst(I64, i64::from(site.holder));
        let o = self.b.ins().uextend(I64, o);
        let ok = self.call(Helper::AddSlot, &[vm, o, shape, a, b.unwrap_or(zero)]);
        self.or_else(ok, slow);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    /// Everything below the top values gets to its place in memory, so that
    /// this does not depend on which way is taken.
    fn quiet_below(&mut self, n: usize) {
        for i in 0..self.stack.len() - n {
            if self.stack[i].ty() == Ty::Any {
                self.settle(i);
            }
        }
    }

    fn quick(&self, f: Obj) -> Option<crate::object::Quick> {
        match self.vm.heap.kind(f) {
            Kind::Native(n) if n.realm == self.vm.realm => n.quick,
            _ => None,
        }
    }

    /// Where an object of this shape has what such a getter shows.
    fn field(&self, f: Obj, shape: u32) -> Option<(i32, crate::value::Key)> {
        let Kind::Native(n) = self.vm.heap.kind(f) else { return None };
        let f = n.field.filter(|_| n.realm == self.vm.realm)?;
        self.vm.heap.slot_in_shape(shape, f.0).map(|(i, _)| (i as i32, f.1))
    }

    /// Whether a place is about a property with a function behind it, which is
    /// none that is known here.
    fn is_getter(&self, i: u32) -> bool {
        let Some(site) = self.site(i).filter(|s| s.slot != MISSING) else { return false };
        // Only the prototype is known here; others have the function there.
        let Some(holder) = (site.holder != u32::MAX).then(|| self.vm.heap.get(Obj(site.holder))) else { return false };
        match holder.slots.get(site.slot as usize) {
            Some(Js::Accessor(Some(f), _)) => {
                !matches!(self.vm.known.get(&f.obj()), Some(Known::TypedLen))
                    && self.quick(f.obj()).is_none()
                    && self.field(f.obj(), site.shape).is_none()
            }
            _ => false,
        }
    }

    fn ask_getter(&mut self, taken: usize) {
        self.heavy(Helper::Getter, 0);
        self.after_step(taken, 1);
        self.expect();
    }

    fn get_prop(&mut self, i: u32) {
        if self.is_getter(i) {
            return self.ask_getter(1);
        }
        let top = self.stack.len() - 1;
        let (v, home) = (self.stack[top], self.home(top));
        self.read(1, |s, slow| s.property(v, home, i, slow));
    }

    fn get_method(&mut self, i: u32) {
        // `o` moves up, the function takes its place.
        let top = self.stack.len() - 1;
        let v = self.stack[top];
        let in_dictionary = self.linked.places[i as usize].site.get().shape == DICTIONARY;
        if self.site(i).is_none() && !in_dictionary || seen::one(self.note()) != Some(Ty::Obj) {
            self.step(1, 2);
            return;
        }
        for i in 0..top {
            if self.stack[i].ty() == Ty::Any {
                self.settle(i);
            }
        }
        let state = (self.locals.clone(), self.stack.clone());
        let home = self.home(top);
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let f = self.b.append_block_param(done, I32);
        let (a, _) = self.property(v, home, i, slow);
        let tag = self.tag_of(a);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.obj));
        self.or_else(ok, slow);
        let x = self.high(a);
        // The receiver, in memory if it is there anyway.
        self.stack.push(v);
        if v.ty() == Ty::Any {
            if v == V::Mem {
                self.relocate(v, top, top + 1);
            } else {
                self.settle(top + 1);
            }
            self.stack[top + 1] = V::Mem;
        }
        self.stack[top] = V::Obj(f);
        self.b.ins().jump(done, &[x.into()]);
        let after = (self.locals.clone(), self.stack.clone());

        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            self.miss(1, 2);
            let home = self.home(top);
            let (a, _) = self.load_words(home);
            let tag = self.tag_of(a);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.obj));
            let e = self.exit(self.pc + 1, WRONG);
            self.or_else(ok, e);
            let x = self.high(a);
            self.b.ins().jump(done, &[x.into()]);
        }
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
    }

    fn set_prop(&mut self, i: u32) {
        let n = self.stack.len();
        let (o, v) = (self.stack[n - 2], self.stack[n - 1]);
        let site = self.site_to_write(i);
        let (Some(site), true) = (site, matches!(o.ty(), Ty::Any | Ty::Obj)) else {
            self.step(2, 1);
            return;
        };
        for i in 0..n - 2 {
            if self.stack[i].ty() == Ty::Any {
                self.settle(i);
            }
        }
        if v.ty() == Ty::Any {
            self.settle(n - 1);
        }
        let v = self.stack[n - 1];
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let (home_o, home_v) = (self.home(n - 2), self.home(n - 1));
        let x = self.as_object(o, home_o, slow).unwrap_or_else(|| unreachable!("checked"));
        if site.holder != u32::MAX {
            let vm = self.b.use_var(self.vm_ptr);
            let e = self.b.ins().load(I32, mem(), vm, self.l.epoch);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, e, i64::from(site.epoch as i32));
            self.or_else(ok, slow);
            self.add_slot(x, site, v, home_v, slow);
            let (a, b) = if v == V::Mem { self.load_words(home_v) } else { (x, x) };
            self.stack.pop();
            self.drop_top();
            if v == V::Mem {
                self.store_words(home_o, (a, Some(b)));
            }
            self.stack.push(v);
            self.b.ins().jump(done, &[]);
            let after = (self.locals.clone(), self.stack.clone());
            self.b.switch_to_block(slow);
            (self.locals, self.stack) = state;
            self.miss(2, 1);
            self.b.ins().jump(done, &[]);
            self.b.switch_to_block(done);
            (self.locals, self.stack) = after;
            return;
        }
        let at = self.object(x);
        self.check_shape(at, site.shape, slow);
        let slots = self.slots_of(at);
        let place = site.slot as i32 * 16;
        let old = self.b.ins().load(I64, mem(), slots, place);
        let tag = self.tag_of(old);
        let ok = self.b.ins().icmp_imm(IntCC::UnsignedGreaterThan, tag, 1);
        self.or_else(ok, slow);
        let old_b = self.b.ins().load(I64, mem(), slots, place + 8);
        let (a, b) = self.words(v, home_v);
        if let (Ty::Any, Some(b)) = (v.ty(), b) {
            self.retain((a, b));
        }
        self.b.ins().store(mem(), a, slots, place);
        if let Some(b) = b {
            self.b.ins().store(mem(), b, slots, place + 8);
        }
        self.tell_changed(v, at, self.l.age);
        self.let_go((old, old_b));
        self.stack.pop();
        self.drop_top();
        if v == V::Mem {
            self.store_words(home_o, (a, b));
        }
        self.stack.push(v);
        self.b.ins().jump(done, &[]);
        let after = (self.locals.clone(), self.stack.clone());
        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            self.miss(2, 1);
            self.b.ins().jump(done, &[]);
        }
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
    }

    /// The number of an element, or `slow`.
    fn index(&mut self, v: V, home: usize, slow: Block) -> Option<Value> {
        let f = match v {
            V::Const(_) | V::Int(_) => {
                let i = self.int(v);
                return Some(self.b.ins().sextend(I64, i));
            }
            V::Num(f) => f,
            v if v.ty() == Ty::Any => {
                let (a, b) = self.words(v, home);
                let tag = self.tag_of(a);
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.num));
                self.or_else(ok, slow);
                self.b.ins().bitcast(F64, mem_cast(), b?)
            }
            _ => return None,
        };
        let (i, ok) = self.exact_int(f);
        self.or_else(ok, slow);
        Some(self.b.ins().sextend(I64, i))
    }

    /// The address of an element of a list that exists.
    fn element(&mut self, o: V, home_o: usize, key: V, home_k: usize, slow: Block) -> Option<(Value, Value)> {
        let l = self.l;
        let o = self.as_object(o, home_o, slow)?;
        let i = self.index(key, home_k, slow)?;
        let at = self.object(o);
        let kind = self.b.ins().uload8(I32, mem(), at, l.kind);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.array));
        self.or_else(ok, slow);
        let n = self.b.ins().load(I64, mem(), at, l.kind + l.list + l.vec_len);
        let ok = self.b.ins().icmp(IntCC::UnsignedLessThan, i, n);
        self.or_else(ok, slow);
        let items = self.b.ins().load(I64, mem(), at, l.kind + l.list + l.vec_ptr);
        let i = self.b.ins().ishl_imm(i, 4);
        Some((self.b.ins().iadd(items, i), at))
    }

    fn get_index(&mut self) {
        let n = self.stack.len();
        let (o, key) = (self.stack[n - 2], self.stack[n - 1]);
        let is_list = matches!(o.ty(), Ty::Any | Ty::Obj) && (key.is_number() || key.ty() == Ty::Any);
        let by_symbol = self.linked.heat.is_symbol(self.pc);
        if by_symbol && key.ty() == Ty::Any && matches!(o.ty(), Ty::Any | Ty::Obj) {
            let (home_o, home_k) = (self.home(n - 2), self.home(n - 1));
            self.read(2, |s, slow| {
                let o = s.as_object(o, home_o, slow).unwrap_or_else(|| unreachable!("checked above"));
                let (k, _) = s.words(key, home_k);
                let tag = s.tag_of(k);
                let ok = s.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(s.l.sym));
                s.or_else(ok, slow);
                let k = s.b.ins().ushr_imm(k, 32);
                let o = s.b.ins().uextend(I64, o);
                let vm = s.b.use_var(s.vm_ptr);
                let at = s.call(Helper::Place, &[vm, o, k]);
                s.or_else(at, slow);
                (s.b.ins().load(I64, mem(), at, 0), s.b.ins().load(I64, mem(), at, 8))
            });
            return;
        }
        if !is_list || self.note() & seen::TYPED != 0 {
            self.typed_index();
            return;
        }
        let (home_o, home_k) = (self.home(n - 2), self.home(n - 1));
        self.read(2, |s, slow| {
            let Some((at, _)) = s.element(o, home_o, key, home_k, slow) else {
                s.b.ins().jump(slow, &[]);
                let b = s.b.create_block();
                s.b.switch_to_block(b);
                let z = s.b.ins().iconst(I64, 0);
                return (z, z);
            };
            let (a, b) = (s.b.ins().load(I64, mem(), at, 0), s.b.ins().load(I64, mem(), at, 8));
            if seen::one(s.note()).is_none() {
                let tag = s.tag_of(a);
                let ok = s.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(s.l.empty));
                s.or_else(ok, slow);
            }
            (a, b)
        });
    }

    /// Takes a value of a type that is known before. `fast` makes it, or the
    /// interpreter does it if that jumps to the block it is given. If the
    /// interpreter comes to another type, it goes on by itself.
    fn either(&mut self, taken: usize, ty: Ty, slowly: Helper, fast: impl FnOnce(&mut Self, Block) -> V) {
        self.quiet_below(taken);
        let n = self.stack.len();
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let v = fast(self, slow);
        for _ in 0..taken {
            self.drop_top();
        }
        let out = self.b.append_block_param(done, if ty == Ty::Num { F64 } else { I32 });
        let x = if ty == Ty::Num { self.num(v) } else { self.int(v) };
        self.b.ins().jump(done, &[x.into()]);
        let after = (self.locals.clone(), self.stack.clone());

        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            let argc = if slowly == Helper::Step { 0 } else { taken - 2 };
            self.heavy(slowly, argc);
            self.after_step(taken, 1);
            let home = self.home(n - taken);
            let (a, b) = self.load_words(home);
            let tag = self.tag_of(a);
            let want = i64::from(self.tag(ty));
            let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, want);
            let e = self.exit(self.pc + 1, WRONG);
            self.or_else(ok, e);
            let x = match self.unpack(ty, a, b) {
                V::Num(f) if ty == Ty::Int => {
                    let (i, ok) = self.exact_int(f);
                    self.or_else(ok, e);
                    i
                }
                V::Num(v) | V::Bool(v) | V::Obj(v) => v,
                _ => unreachable!("only for these types"),
            };
            self.b.ins().jump(done, &[x.into()]);
        }
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
        self.stack.push(match ty {
            Ty::Num => V::Num(out),
            Ty::Int => V::Int(out),
            Ty::Bool => V::Bool(out),
            _ => V::Obj(out),
        });
    }

    /// The address of an element of a typed array.
    fn typed_place(&mut self, e: Element, o: (V, usize), key: (V, usize), slow: Block) -> Option<Value> {
        let l = self.l;
        let x = self.as_object(o.0, o.1, slow)?;
        let i = self.index(key.0, key.1, slow)?;
        let at = self.object(x);
        let kind = self.b.ins().uload8(I32, mem(), at, l.kind);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.typed));
        self.or_else(ok, slow);
        let view = self.b.ins().load(I64, mem(), at, l.kind + l.boxed);
        let have = self.b.ins().uload8(I32, mem(), view, l.typed_element);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, have, e as i64);
        self.or_else(ok, slow);
        let n = self.b.ins().load(I64, mem(), view, l.typed_length);
        let ok = self.b.ins().icmp(IntCC::UnsignedLessThan, i, n);
        self.or_else(ok, slow);
        let buffer = self.b.ins().load(I32, mem(), view, l.typed_buffer);
        let buffer = self.object(buffer);
        let kind = self.b.ins().uload8(I32, mem(), buffer, l.kind);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.buffer));
        self.or_else(ok, slow);
        let from = self.b.ins().load(I64, mem(), view, l.typed_offset);
        let size = e.size() as i64;
        let i = self.b.ins().imul_imm(i, size);
        let from = self.b.ins().iadd(from, i);
        let end = self.b.ins().iadd_imm(from, size);
        let n = self.b.ins().load(I64, mem(), buffer, l.kind + l.list + l.vec_len);
        let ok = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, n);
        self.or_else(ok, slow);
        let bytes = self.b.ins().load(I64, mem(), buffer, l.kind + l.list + l.vec_ptr);
        Some(self.b.ins().iadd(bytes, from))
    }

    fn typed_index(&mut self) {
        let n = self.stack.len();
        let (o, key) = ((self.stack[n - 2], self.home(n - 2)), (self.stack[n - 1], self.home(n - 1)));
        let fits = matches!(o.0.ty(), Ty::Any | Ty::Obj) && (key.0.is_number() || key.0.ty() == Ty::Any);
        let e = self.linked.heat.element(self.pc).filter(|e| !matches!(e, Element::I64 | Element::U64 | Element::F16));
        let (Some(e), true) = (e, fits) else {
            self.step(2, 1);
            self.expect();
            return;
        };
        let ty = if matches!(e, Element::U32 | Element::F32 | Element::F64) { Ty::Num } else { Ty::Int };
        self.either(2, ty, Helper::Step, |s, slow| {
            let at = s.typed_place(e, o, key, slow).unwrap_or_else(|| unreachable!("checked above"));
            let i = s.b.ins();
            match e {
                Element::I8 => V::Int(i.sload8(I32, raw(), at, 0)),
                Element::U8 | Element::U8Clamped => V::Int(i.uload8(I32, raw(), at, 0)),
                Element::I16 => V::Int(i.sload16(I32, raw(), at, 0)),
                Element::U16 => V::Int(i.uload16(I32, raw(), at, 0)),
                Element::I32 => V::Int(i.load(I32, raw(), at, 0)),
                Element::U32 => {
                    let v = i.load(I32, raw(), at, 0);
                    let v = s.b.ins().uextend(I64, v);
                    V::Num(s.b.ins().fcvt_from_sint(F64, v))
                }
                Element::F32 => {
                    let v = i.load(F32, raw(), at, 0);
                    V::Num(s.b.ins().fpromote(F64, v))
                }
                _ => V::Num(i.load(F64, raw(), at, 0)),
            }
        });
    }

    fn set_typed(&mut self) {
        let n = self.stack.len();
        let (o, key) = ((self.stack[n - 3], self.home(n - 3)), (self.stack[n - 2], self.home(n - 2)));
        let v = self.stack[n - 1];
        let fits =
            matches!(o.0.ty(), Ty::Any | Ty::Obj) && (key.0.is_number() || key.0.ty() == Ty::Any) && v.is_number();
        let no = |e: &Element| !matches!(e, Element::I64 | Element::U64 | Element::U8Clamped | Element::F16);
        let (Some(e), true) = (self.linked.heat.element(self.pc).filter(no), fits) else {
            self.step(3, 1);
            return;
        };
        self.quiet_below(1);
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let at = self.typed_place(e, o, key, slow).unwrap_or_else(|| unreachable!("checked above"));
        match e {
            Element::F64 => {
                let x = self.num(v);
                self.b.ins().store(raw(), x, at, 0);
            }
            Element::F32 => {
                let x = self.num(v);
                let x = self.b.ins().fdemote(F32, x);
                self.b.ins().store(raw(), x, at, 0);
            }
            e => {
                let x = self.wrap(v);
                match e.size() {
                    1 => self.b.ins().istore8(raw(), x, at, 0),
                    2 => self.b.ins().istore16(raw(), x, at, 0),
                    _ => self.b.ins().store(raw(), x, at, 0),
                };
            }
        }
        self.stack.pop();
        self.drop_top();
        self.drop_top();
        self.stack.push(v);
        self.b.ins().jump(done, &[]);
        let after = (self.locals.clone(), self.stack.clone());
        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            self.miss(3, 1);
            self.b.ins().jump(done, &[]);
        }
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
    }

    fn set_index(&mut self) {
        let n = self.stack.len();
        let (o, key, v) = (self.stack[n - 3], self.stack[n - 2], self.stack[n - 1]);
        let is_list = matches!(o.ty(), Ty::Any | Ty::Obj) && (key.is_number() || key.ty() == Ty::Any);
        if self.note() & seen::TYPED != 0 {
            self.set_typed();
            return;
        }
        if !is_list {
            self.step(3, 1);
            return;
        }
        for i in 0..n - 3 {
            if self.stack[i].ty() == Ty::Any {
                self.settle(i);
            }
        }
        if v.ty() == Ty::Any {
            self.settle(n - 1);
        }
        let v = if v.ty() == Ty::Any { V::Mem } else { v };
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let homes = [self.home(n - 3), self.home(n - 2), self.home(n - 1)];
        let (at, object) =
            self.element(o, homes[0], key, homes[1], slow).unwrap_or_else(|| unreachable!("checked above"));
        let frozen = self.b.ins().uload8(I32, mem(), object, self.l.frozen);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, frozen, 0);
        self.or_else(ok, slow);
        let old = self.b.ins().load(I64, mem(), at, 0);
        let tag = self.tag_of(old);
        let ok = self.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(self.l.empty));
        self.or_else(ok, slow);
        let old_b = self.b.ins().load(I64, mem(), at, 8);
        let (a, b) = self.words(v, homes[2]);
        if let (V::Mem, Some(b)) = (v, b) {
            self.retain((a, b));
        }
        self.b.ins().store(mem(), a, at, 0);
        if let Some(b) = b {
            self.b.ins().store(mem(), b, at, 8);
        }
        self.tell_changed(v, object, self.l.age);
        self.let_go((old, old_b));
        self.stack.pop();
        self.drop_top();
        self.drop_top();
        if v == V::Mem {
            self.store_words(homes[0], (a, b));
        }
        self.stack.push(v);
        self.b.ins().jump(done, &[]);
        let after = (self.locals.clone(), self.stack.clone());
        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        if self.smooth {
            self.leave(self.pc, BUMP);
        } else {
            self.miss(3, 1);
            self.b.ins().jump(done, &[]);
        }
        self.b.switch_to_block(done);
        (self.locals, self.stack) = after;
    }

    /// The address of a variable that several functions share.
    fn shared(&mut self, id: Value) -> Value {
        let all = self.b.ins().iconst(I64, self.vm.heap.places().1 as i64);
        let i = self.b.ins().uextend(I64, id);
        let at = self.b.ins().imul_imm(i, self.l.cell_size);
        let at = self.b.ins().iadd(all, at);
        self.b.ins().iadd_imm(at, i64::from(self.l.cell_value))
    }

    fn own_cell(&mut self, i: u32) -> Value {
        let (a, _) = self.load_words(i as usize);
        let id = self.high(a);
        self.shared(id)
    }

    /// A variable of an outer function: its place is known by now.
    fn upper(&mut self, i: u32) -> Value {
        let all = self.b.use_var(self.captures);
        let id = self.b.ins().load(I32, mem(), all, i as i32 * 4);
        self.shared(id)
    }

    fn get_shared(&mut self, at: impl FnOnce(&mut Self) -> Value) {
        self.read(0, |s, slow| {
            let at = at(s);
            let (a, b) = (s.b.ins().load(I64, mem(), at, 0), s.b.ins().load(I64, mem(), at, 8));
            if seen::one(s.note()).is_none() {
                let tag = s.tag_of(a);
                let ok = s.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(s.l.empty));
                s.or_else(ok, slow);
            }
            (a, b)
        });
    }

    fn set_shared(&mut self, at: Value, check: bool) {
        let top = self.stack.len() - 1;
        let v = self.stack[top];
        let old = self.b.ins().load(I64, mem(), at, 0);
        if check {
            let tag = self.tag_of(old);
            let ok = self.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(self.l.empty));
            self.guard(ok);
        }
        let old_b = self.b.ins().load(I64, mem(), at, 8);
        let home = self.home(top);
        let (a, b) = self.words(v, home);
        if let (true, Some(b)) = (v.ty() == Ty::Any && v != V::Mem, b) {
            self.retain((a, b));
        }
        self.b.ins().store(mem(), a, at, 0);
        if let Some(b) = b {
            self.b.ins().store(mem(), b, at, 8);
        }
        self.tell_changed(v, at, self.l.cell_age);
        self.let_go((old, old_b));
        self.stack.pop();
    }

    /// The object or variable at `at` refers to `v` now. If it is old, the
    /// collector has to know.
    fn tell_changed(&mut self, v: V, at: Value, age: i32) {
        if !matches!(v.ty(), Ty::Any | Ty::Obj) {
            return;
        }
        let age = self.b.ins().uload8(I32, mem(), at, age);
        let is_old = self.b.ins().icmp_imm(IntCC::Equal, age, crate::heap::Age::Old as i64);
        let (tell, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(tell);
        self.b.ins().brif(is_old, tell, &[], next, &[]);
        self.b.switch_to_block(tell);
        let vm = self.b.use_var(self.vm_ptr);
        self.call(Helper::Changed, &[vm, at]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }

    // ---- Instructions ----

    fn local(&mut self, i: u32) {
        let v = match self.locals[i as usize].v {
            V::Mem => V::Local(i),
            v => v,
        };
        self.push(v);
    }

    fn unless(&mut self, op: Op, t: u32) -> Result<(), Failed> {
        match self.compare(op) {
            Some(c) => self.branch_on(c, false, t as usize, |_| {}),
            None => {
                self.heavy(Helper::Step, 0);
                self.after_step(2, 0);
                self.jumped(t, |_| {})
            }
        }
    }

    /// Goes where the interpreter wants to after a step.
    fn jumped(&mut self, t: u32, then: impl FnOnce(&mut Self)) -> Result<(), Failed> {
        let vm = self.b.use_var(self.vm_ptr);
        let pc = self.b.ins().load(I64, mem(), vm, self.l.pc);
        let c = self.b.ins().icmp_imm(IntCC::Equal, pc, i64::from(t));
        self.branch(c, t as usize, then)
    }

    /// Whether the interpreter has never been here, as far as it can be told.
    /// Then nothing is known about types, and it should go first.
    fn is_new(&self, op: Op) -> bool {
        let tells = matches!(
            op,
            Op::GetProp(_)
                | Op::GetLocalProp(..)
                | Op::GetThisProp(_)
                | Op::GetMethod(_)
                | Op::GetGlobal(_)
                | Op::GetIndex
                | Op::GetUp(_)
                | Op::GetUpFree(_)
                | Op::GetUpCheck(_)
                | Op::GetCell(_)
                | Op::GetCellCheck(_)
                | Op::Call(_)
                | Op::New(_)
        );
        tells && self.note() == 0 && self.vm.limits.hot > 0
    }

    /// Returns whether the next instruction can be reached from here.
    fn instruction(&mut self, op: Op) -> Result<bool, Failed> {
        let pc = self.pc;
        if self.is_new(op) {
            self.leave(pc, WRONG);
            return Ok(false);
        }
        match op {
            Op::Nop => {}
            Op::Const(i) => match &self.linked.consts[i as usize] {
                Js::Num(n) if f64::from(*n as i32) == *n && (*n != 0.0 || n.is_sign_positive()) => {
                    self.push(V::Const(*n as i32));
                }
                Js::Num(n) => {
                    let v = self.b.ins().f64const(*n);
                    self.push(V::Num(v));
                }
                _ => self.push(V::Shared(i)),
            },
            Op::Int(i) => self.push(V::Const(i)),
            Op::Undefined => self.push(V::Undefined),
            Op::Null => self.push(V::Null),
            Op::True | Op::False => {
                let v = self.b.ins().iconst(I32, i64::from(op == Op::True));
                self.push(V::Bool(v));
            }
            Op::Pop => self.drop_top(),
            Op::Dup | Op::Dup2 => {
                let n = if op == Op::Dup { 1 } else { 2 };
                for _ in 0..n {
                    let from = self.stack.len() - n;
                    let v = self.stack[from];
                    let v = if v == V::Mem {
                        let (a, b) = self.load_words(self.home(from));
                        V::Pair(a, b)
                    } else {
                        v
                    };
                    self.push(v);
                    // Others may change the original.
                    if matches!(v, V::Pair(..)) {
                        self.settle(self.stack.len() - 1);
                    }
                }
            }
            Op::Reverse(n) => {
                let n = n as usize;
                let at = self.stack.len() - n;
                let old: Vec<V> = self.stack[at..].to_vec();
                let read: Vec<_> =
                    (0..n).map(|i| (old[i] == V::Mem).then(|| self.load_words(self.home(at + i)))).collect();
                for i in 0..n {
                    let to = n - 1 - i;
                    if let Some((a, b)) = read[i] {
                        self.store_words(self.home(at + to), (a, Some(b)));
                    }
                    self.stack[at + to] = old[i];
                }
            }
            Op::UnlessPlain(t) => {
                let vm = self.b.use_var(self.vm_ptr);
                let ok = self.call(Helper::Plain, &[vm]);
                let no = self.b.ins().icmp_imm(IntCC::Equal, ok, 0);
                self.branch(no, t as usize, |_| {})?;
            }
            Op::TakeItems(n, t) => {
                self.heavy(Helper::TakeItems, n as usize);
                self.jumped(t, |_| {})?;
                self.after_step(1, n as usize);
            }
            Op::MakeObject(n, _) => {
                self.heavy(Helper::MakeObject, n as usize);
                self.after_step(n as usize, 1);
                self.known(Ty::Obj);
            }
            Op::Swap | Op::Rot3 | Op::Rot4 => {
                let n = match op {
                    Op::Swap => 2,
                    Op::Rot3 => 3,
                    _ => 4,
                };
                let at = self.stack.len() - n;
                let old: Vec<V> = self.stack[at..].to_vec();
                // Read all that is in memory before writing any of it.
                let read: Vec<_> =
                    (0..n).map(|i| (old[i] == V::Mem).then(|| self.load_words(self.home(at + i)))).collect();
                for i in 0..n {
                    let to = (i + 1) % n;
                    if let Some((a, b)) = read[i] {
                        self.store_words(self.home(at + to), (a, Some(b)));
                    }
                    self.stack[at + to] = old[i];
                }
            }
            Op::Nip => {
                let n = self.stack.len();
                let v = self.stack[n - 1];
                let w = if v == V::Mem { Some(self.load_words(self.home(n - 1))) } else { None };
                self.stack.pop();
                self.drop_top();
                if let Some((a, b)) = w {
                    self.store_words(self.home(n - 2), (a, Some(b)));
                }
                self.push(v);
            }
            Op::Prologue => {
                let code = &self.linked.code;
                if !(code.specials.is_empty() && code.boxed.is_empty() && code.module.is_none()) {
                    self.heavy(Helper::Prologue, 0);
                }
                if code.module.is_some() {
                    return Err("module");
                }
                let changed: Vec<u32> = code.specials.iter().map(|s| s.1).chain(code.boxed.iter().copied()).collect();
                changed.into_iter().for_each(|i| self.forget(i));
            }
            Op::Own => self.heavy(Helper::Own, 0),
            Op::GetLocal(i) => self.local(i),
            Op::GetLocals(a, b) => {
                self.local(u32::from(a));
                self.local(u32::from(b));
            }
            Op::GetLocalCheck(i) => {
                if self.locals[i as usize].v == V::Mem {
                    let (a, _) = self.load_words(i as usize);
                    let tag = self.tag_of(a);
                    let ok = self.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(self.l.empty));
                    self.guard(ok);
                }
                self.local(i);
            }
            Op::SetLocal(i) => self.assign(i),
            Op::SetLocalCheck(i) => {
                if self.locals[i as usize].v == V::Mem {
                    let (a, _) = self.load_words(i as usize);
                    let tag = self.tag_of(a);
                    let ok = self.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(self.l.empty));
                    self.guard(ok);
                }
                self.assign(i);
            }
            Op::Declare(i) => {
                for j in 0..self.stack.len() {
                    if self.stack[j] == V::Local(i) {
                        self.settle(j);
                    }
                }
                if self.locals[i as usize].v == V::Mem {
                    self.release(i as usize);
                }
                let e = self.b.ins().iconst(I64, i64::from(self.l.empty));
                self.store_words(i as usize, (e, None));
                self.forget(i);
            }
            Op::DeclareCell(i) | Op::CopyCell(i) => {
                let (a, b) = if matches!(op, Op::DeclareCell(_)) {
                    let e = self.b.ins().iconst(I64, i64::from(self.l.empty));
                    (e, e)
                } else {
                    let at = self.own_cell(i);
                    (self.b.ins().load(I64, mem(), at, 0), self.b.ins().load(I64, mem(), at, 8))
                };
                let vm = self.b.use_var(self.vm_ptr);
                let c = self.call(Helper::NewCell, &[vm, a, b]);
                let c = self.b.ins().ireduce(I32, c);
                let w = self.with_tag(self.l.cell, c);
                if self.locals[i as usize].v == V::Mem {
                    self.release(i as usize);
                }
                self.store_words(i as usize, (w, None));
                self.forget(i);
            }
            Op::Closure(i) => {
                let vm = self.b.use_var(self.vm_ptr);
                let i = self.b.ins().iconst(I64, i64::from(i));
                let o = self.call(Helper::Closure, &[vm, i]);
                let o = self.b.ins().ireduce(I32, o);
                self.push(V::Obj(o));
            }
            Op::CallSpread => {
                self.heavy(Helper::Spread, 0);
                self.after_step(3, 1);
                self.expect();
            }
            Op::NewSpread => {
                self.heavy(Helper::NewSpread, 0);
                self.after_step(2, 1);
                self.known(Ty::Obj);
            }
            Op::StepUp(i) | Op::StepDown(i) => {
                let d = if matches!(op, Op::StepUp(_)) { 1 } else { -1 };
                self.local(i);
                if !self.plus(d) {
                    self.stack.pop();
                    self.step(0, 0);
                    self.forget(i);
                    return Ok(true);
                }
                self.assign(i);
            }
            Op::Step(d) => {
                if !self.plus(i32::from(d)) {
                    self.step(1, 1);
                }
            }
            Op::ToNumeric | Op::ToNumber => {
                let top = self.stack.len() - 1;
                if self.stack[top].is_number() {
                } else if self.note() & seen::OTHER == 0 && self.stack[top].ty() == Ty::Any {
                    let owned = self.stack[top] == V::Mem;
                    let _ = owned;
                    self.number_at(0);
                } else {
                    self.step(1, 1);
                }
            }

            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem | Op::Exp => match self.arithmetic(op) {
                Some(v) => self.push(v),
                None if op == Op::Add => self.add_texts(),
                None => self.step(2, 1),
            },
            Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => match self.bits(op) {
                Some(v) => self.push(v),
                None => self.step(2, 1),
            },
            Op::BitNot => {
                self.push(V::Const(-1));
                match self.bits(Op::BitXor) {
                    Some(v) => self.push(v),
                    None => {
                        self.stack.pop();
                        self.step(1, 1);
                    }
                }
            }
            Op::Neg => {
                let top = self.stack.len() - 1;
                let plain =
                    self.stack[top].is_number() || self.stack[top].ty() == Ty::Any && self.note() & seen::OTHER == 0;
                if !plain {
                    self.step(1, 1);
                    return Ok(true);
                }
                self.number_at(0);
                let v = self.stack[top];
                self.stack[top] = match v {
                    V::Const(n) if n != 0 && n != i32::MIN => V::Const(-n),
                    v => {
                        let n = self.num(v);
                        V::Num(self.b.ins().fneg(n))
                    }
                };
            }
            Op::Lt | Op::Le | Op::Gt | Op::Ge => match self.compare(op) {
                Some(c) => {
                    let c = self.b.ins().uextend(I32, c);
                    self.push(V::Bool(c));
                }
                None => self.step(2, 1),
            },
            Op::StrictEq | Op::StrictNe => {
                let mut c = self.same();
                if op == Op::StrictNe {
                    c = self.b.ins().bxor_imm(c, 1);
                }
                let c = self.b.ins().uextend(I32, c);
                self.push(V::Bool(c));
            }
            Op::Eq | Op::Ne => {
                let n = self.stack.len();
                let (a, b) = (self.stack[n - 2], self.stack[n - 1]);
                if a.ty() != Ty::Any && (a.ty() == b.ty() || a.is_number() && b.is_number()) {
                    let mut c = self.same();
                    if op == Op::Ne {
                        c = self.b.ins().bxor_imm(c, 1);
                    }
                    let c = self.b.ins().uextend(I32, c);
                    self.push(V::Bool(c));
                } else {
                    self.step(2, 1);
                    self.known(Ty::Bool);
                }
            }
            Op::Not => {
                let top = self.stack.len() - 1;
                let c = self.truthy(top);
                self.drop_top();
                let c = self.b.ins().bxor_imm(c, 1);
                let c = self.b.ins().uextend(I32, c);
                self.push(V::Bool(c));
            }

            Op::Jump(t) => {
                self.jump(t as usize)?;
                return Ok(false);
            }
            Op::Choose(i) => {
                self.choose(i as usize)?;
                return Ok(false);
            }
            Op::Loop(t) => {
                let n = self.b.use_var(self.rounds);
                let n = self.b.ins().iadd_imm(n, -1);
                self.b.def_var(self.rounds, n);
                let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThan, n, 0);
                // Once in a while the interpreter looks after everything.
                let e = self.exit(pc, GO_ON);
                self.or_else(ok, e);
                self.jump(t as usize)?;
                return Ok(false);
            }
            Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                let top = self.stack.len() - 1;
                let c = self.truthy(top);
                self.drop_top();
                self.branch_on(c, matches!(op, Op::JumpIfTrue(_)), t as usize, |_| {})?;
            }
            Op::AndJump(t) | Op::OrJump(t) => {
                let top = self.stack.len() - 1;
                let c = self.truthy(top);
                self.branch_on(c, matches!(op, Op::OrJump(_)), t as usize, |_| {})?;
                self.drop_top();
            }
            Op::NullishJump(t) | Op::JumpIfDefined(t) | Op::JumpIfNullish(t) => {
                let top = self.stack.len() - 1;
                let (v, home) = (self.stack[top], self.home(top));
                let (a, _) = self.words(v, home);
                let tag = self.tag_of(a);
                let u = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.undefined));
                let mut c = u;
                if !matches!(op, Op::JumpIfDefined(_)) {
                    let n = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.null));
                    c = self.b.ins().bor(u, n);
                }
                if matches!(op, Op::JumpIfNullish(_)) {
                    // Neither needs dropping.
                    self.branch(c, t as usize, |s| {
                        s.stack.pop();
                    })?;
                } else {
                    self.branch_on(c, false, t as usize, |_| {})?;
                    self.stack.pop();
                }
            }
            Op::JumpIfNoFunction(t) => {
                let n = self.stack.len();
                let (v, home) = (self.stack[n - 2], self.home(n - 2));
                let (a, _) = self.words(v, home);
                let tag = self.tag_of(a);
                let u = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.undefined));
                let n = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.null));
                let c = self.b.ins().bor(u, n);
                self.branch(c, t as usize, |s| {
                    s.drop_top();
                    s.stack.pop();
                })?;
            }
            Op::UnlessLt(t) | Op::UnlessLe(t) | Op::UnlessGt(t) | Op::UnlessGe(t) => self.unless(op, t)?,
            Op::UnlessEq(t) | Op::UnlessNe(t) => {
                let c = self.same();
                self.branch_on(c, matches!(op, Op::UnlessNe(_)), t as usize, |_| {})?;
            }

            Op::GetProp(i) => self.get_prop(i),
            Op::GetLocalProp(_, i) if self.is_getter(i.into()) => self.ask_getter(0),
            Op::GetThisProp(i) if self.is_getter(i) => self.ask_getter(0),
            Op::GetLocalProp(a, i) => {
                self.sync(a as usize);
                let v = match self.locals[a as usize].v {
                    V::Mem => V::Local(u32::from(a)),
                    v => v,
                };
                self.read(0, |s, slow| s.property(v, a as usize, u32::from(i), slow));
            }
            Op::GetThisProp(i) => self.this_prop(i),
            Op::GetMethod(i) => self.get_method(i),
            Op::SetProp(i) => self.set_prop(i),
            Op::GetIndex => self.get_index(),
            Op::SetIndex => self.set_index(),
            Op::GetCell(i) | Op::GetCellCheck(i) => self.get_shared(|s| s.own_cell(i)),
            Op::GetUp(i) | Op::GetUpCheck(i) => self.get_shared(|s| s.upper(i)),
            Op::GetUpFree(i) => {
                self.get_shared(|s| s.upper(i));
                self.instruction(Op::Undefined)?;
            }
            Op::UnlessLocal(a, t) => {
                self.instruction(Op::GetLocal(a.into()))?;
                return self.instruction(Op::JumpIfFalse(t));
            }
            Op::KeepLocal(i) => {
                self.assign(i);
                self.instruction(Op::GetLocal(i))?;
            }
            Op::SetCell(i) | Op::SetCellCheck(i) => {
                let at = self.own_cell(i);
                self.set_shared(at, matches!(op, Op::SetCellCheck(_)));
            }
            Op::SetUp(i) | Op::SetUpCheck(i) => {
                let at = self.upper(i);
                self.set_shared(at, matches!(op, Op::SetUpCheck(_)));
            }
            Op::Special(Special::This) => {
                let f = self.b.use_var(self.frame);
                let (a, b) = (self.b.ins().load(I64, own(), f, -16), self.b.ins().load(I64, own(), f, -8));
                // It never changes, but others may drop their share of it.
                self.push(V::Pair(a, b));
                self.settle(self.stack.len() - 1);
            }

            Op::Call(n) => self.call_function(n as usize),
            Op::New(n) => {
                self.make_object(n as usize);
            }

            Op::IterNext(t) if self.is_counting() => {
                let n = self.stack.len();
                let (at, more) = self.next_element();
                self.branch_on(more, false, t as usize, |s| s.stack[n - 1] = V::Undefined)?;
                self.take_element(at);
            }
            Op::IterNext(t) => {
                self.heavy(Helper::IterStep, 0);
                let height = self.stack.len();
                self.after_step(2, 3);
                self.jumped(t, |s| s.stack.truncate(height))?;
                self.expect();
            }
            Op::ForInNext(t) => {
                self.heavy(Helper::Step, 0);
                self.after_step(0, 1);
                self.jumped(t, |s| {
                    s.stack.pop();
                })?;
            }

            Op::Return | Op::ReturnUndefined => {
                if op == Op::ReturnUndefined {
                    self.push(V::Undefined);
                }
                if self.linked.code.kind == FunctionKind::DerivedConstructor {
                    self.heavy(Helper::ReturnThis, 0);
                    self.after_step(1, 1);
                }
                self.finish();
                return Ok(false);
            }

            // These need more than one step of the interpreter.
            Op::Throw
            | Op::ThrowConst(_)
            | Op::EndFinally(_)
            | Op::InitialYield
            | Op::Yield
            | Op::Resume(_)
            | Op::Await
            | Op::DelegateCall
            | Op::DelegateResult(_)
            | Op::IterResult(_) => {
                self.leave(pc, GO_ON);
                return Ok(false);
            }
            Op::BindThisLocal(i) => {
                self.step(1, 0);
                self.forget(i);
            }
            Op::BindThisCell(_) | Op::BindThisUp(_) => self.step(1, 0),
            Op::GetGlobal(i) | Op::GetGlobalOrUndefined(i) => self.get_global(i),
            Op::NewObject(n) => {
                let vm = self.b.use_var(self.vm_ptr);
                let n = self.b.ins().iconst(I64, i64::from(n));
                let o = self.call(Helper::NewObject, &[vm, n]);
                let o = self.b.ins().ireduce(I32, o);
                self.push(V::Obj(o));
            }
            Op::DefineProp(i) => self.define_prop(i),
            Op::NewArray(n) => {
                self.heavy(Helper::NewArray, n as usize);
                self.after_step(n as usize, 1);
                self.known(Ty::Obj);
            }
            Op::Iterate => {
                self.heavy(Helper::Iterate, 0);
                self.after_step(1, 2);
                if self.note() == seen::NUM {
                    // The list itself, and the number of the next element.
                    let i = self.stack.len() - 2;
                    let (a, _) = self.load_words(self.home(i + 1));
                    let tag = self.tag_of(a);
                    let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.num));
                    let e = self.exit(pc + 1, WRONG);
                    self.or_else(ok, e);
                    let (a, _) = self.load_words(self.home(i));
                    self.stack[i] = V::Obj(self.high(a));
                    self.stack[i + 1] = V::Const(0);
                }
            }
            Op::IterStep => {
                let n = self.stack.len();
                if self.is_counting() {
                    let (at, _) = self.next_element();
                    self.take_element(at);
                } else {
                    self.heavy(Helper::IterStep, 0);
                    self.after_step(2, 3);
                    self.expect();
                }
                debug_assert_eq!(self.stack.len(), n + 1);
            }
            Op::IterClose => {
                let n = self.stack.len();
                if self.stack[n - 1].is_number() && self.stack[n - 2].ty() == Ty::Obj {
                    // Nothing to do, unless somebody has changed iterators.
                    let vm = self.b.use_var(self.vm_ptr);
                    let e = self.b.ins().load(I32, mem(), vm, self.l.epoch);
                    let changed = self.b.ins().icmp_imm(IntCC::NotEqual, e, i64::from(self.vm.heap.epoch as i32));
                    let state = (self.locals.clone(), self.stack.clone());
                    let (odd, on) = (self.b.create_block(), self.b.create_block());
                    self.b.set_cold_block(odd);
                    self.quiet_below(2);
                    self.b.ins().brif(changed, odd, &[], on, &[]);
                    self.b.switch_to_block(odd);
                    let quiet = self.stack.clone();
                    self.heavy(Helper::IterClose, 0);
                    self.b.ins().jump(on, &[]);
                    self.b.switch_to_block(on);
                    (self.locals, self.stack) = (state.0, quiet);
                    self.stack.truncate(n - 2);
                } else {
                    self.heavy(Helper::IterClose, 0);
                    self.after_step(2, 0);
                }
            }
            Op::AppendAll => {
                self.heavy(Helper::AppendAll, 0);
                self.after_step(2, 1);
            }
            Op::RequireObject if matches!(self.stack[self.stack.len() - 1], V::Obj(_)) => {}
            // The rest changes nothing but the top of the stack.
            _ => {
                let Some((taken, given)) = help::effect(op) else { return Err("unknown instruction") };
                if taken > self.stack.len() {
                    return Err("too few values");
                }
                self.step(taken, given);
            }
        }
        Ok(true)
    }

    fn call_function(&mut self, argc: usize) {
        let callee = self.linked.heat.callee(self.pc).filter(|f| self.vm.heap.is_live(*f));
        if let Some(f) = callee
            && let Kind::Function(c) = self.vm.heap.kind(f)
            && let Some(l) = c.code.linked.get()
            && l.simple
            && l.realm == self.vm.realm
            && l.code.rest.is_none()
        {
            let code = super::words::<_, 1>(&c.code)[0];
            self.objects_used.push(f);
            return self.direct_call(argc, code, l, false);
        }
        if let Some(f) = callee
            && let Some(known) = self.vm.known.get(&f).copied()
            && self.known_call(f, known, argc)
        {
            return;
        }
        self.heavy(Helper::Call, argc);
        self.after_step(argc + 2, 1);
        self.expect();
    }

    /// `new` with so many arguments.
    fn make_object(&mut self, argc: usize) {
        let callee = self.linked.heat.callee(self.pc).filter(|f| self.vm.heap.is_live(*f));
        if let Some(f) = callee
            && let Kind::Function(c) = self.vm.heap.kind(f)
            && let Some(l) = c.code.linked.get()
            && l.makes
            && l.realm == self.vm.realm
            && l.code.rest.is_none()
        {
            let code = super::words::<_, 1>(&c.code)[0];
            self.objects_used.push(f);
            return self.direct_call(argc, code, l, true);
        }
        self.heavy(Helper::New, argc);
        self.after_step(argc + 1, 1);
        self.known(Ty::Obj);
    }

    /// `+` where at least one is no number.
    fn add_texts(&mut self) {
        let n = self.stack.len();
        if let V::Local(i) = self.stack[n - 2]
            && self.ops.get(self.pc + 1) == Some(&Op::SetLocal(i))
            && !self.leads[self.pc + 1]
            && !self.stack[..n - 2].contains(&V::Local(i))
        {
            // The variable must not count twice.
            let v = self.stack[n - 1];
            if v == V::Mem {
                let (a, b) = self.load_words(self.home(n - 1));
                self.store_words(self.home(n - 2), (a, Some(b)));
            }
            self.stack.truncate(n - 2);
            self.stack.push(if v == V::Local(i) { V::Local(i) } else { v });
            self.heavy(Helper::AddTo, i as usize);
            self.stack.pop();
            self.skip = true;
            return;
        }
        self.heavy(Helper::Add, 0);
        self.after_step(2, 1);
    }

    /// Does a built-in function itself. False if it cannot.
    fn known_call(&mut self, f: Obj, known: Known, argc: usize) -> bool {
        let n = self.stack.len();
        let args = n - argc;
        let wide = self.note() & seen::WIDE != 0;
        let needed = match known {
            Known::Min | Known::Max | Known::Imul => 2,
            _ => 1,
        };
        if argc != needed
            || matches!(
                known,
                Known::TypedLen | Known::IterNext | Known::GeneratorNext | Known::MatchNext | Known::HelperNext
            )
        {
            return false;
        }
        let a = self.stack[args];
        let ty = match known {
            Known::Push | Known::Imul | Known::CharCode => Ty::Int,
            Known::Floor | Known::Ceil | Known::Trunc | Known::Round if !wide => Ty::Int,
            Known::Min | Known::Max if Self::both_whole(a, self.stack[n - 1]) => Ty::Int,
            Known::Abs if a.ty() == Ty::Int && !wide => Ty::Int,
            _ => Ty::Num,
        };
        let is_text = matches!(known, Known::CharCode);
        let numbers = if matches!(known, Known::Push) { n..n } else { args..n };
        if self.stack[numbers.clone()].iter().any(|v| !v.is_number() && v.ty() != Ty::Any) {
            return false;
        }
        let this = self.stack[args - 1];
        if matches!(known, Known::Push) && !matches!(this.ty(), Ty::Any | Ty::Obj) || is_text && this.ty() != Ty::Any {
            return false;
        }
        self.objects_used.push(f);
        self.either(argc + 2, ty, Helper::Call, |s, slow| {
            let callee = args - 2;
            let home = s.home(callee);
            let v = s.stack[callee];
            let ok = match s.as_object(v, home, slow) {
                Some(x) => s.b.ins().icmp_imm(IntCC::Equal, x, i64::from(f.0 as i32)),
                None => s.b.ins().iconst(I8, 0),
            };
            s.or_else(ok, slow);
            let mut given = [V::Undefined; 2];
            for i in numbers {
                let v = s.stack[i];
                given[i - args] = if v.is_number() {
                    v
                } else {
                    let home = s.home(i);
                    let (a, b) = s.words(v, home);
                    let tag = s.tag_of(a);
                    let ok = s.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(s.l.num));
                    s.or_else(ok, slow);
                    V::Num(s.b.ins().bitcast(F64, mem_cast(), b.unwrap_or(a)))
                };
            }
            s.known_result(known, given, this, slow, ty)
        });
        true
    }

    fn known_result(&mut self, known: Known, [a, b]: [V; 2], this: V, slow: Block, ty: Ty) -> V {
        let whole = a.ty() == Ty::Int;
        match known {
            Known::Floor | Known::Ceil | Known::Trunc | Known::Round if whole => a,
            Known::Floor | Known::Ceil | Known::Trunc | Known::Round => {
                let x = self.num(a);
                let r = match known {
                    Known::Floor => self.b.ins().floor(x),
                    Known::Ceil => self.b.ins().ceil(x),
                    Known::Trunc => self.b.ins().trunc(x),
                    _ => {
                        // Halves go up. Between -0.5 and 0 it is -0, which
                        // the other way knows about.
                        let low = self.b.ins().floor(x);
                        let rest = self.b.ins().fsub(x, low);
                        let half = self.b.ins().f64const(0.5);
                        let one = self.b.ins().f64const(1.0);
                        let more = self.b.ins().fadd(low, one);
                        let up = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, rest, half);
                        let r = self.b.ins().select(up, more, low);
                        let zero = self.b.ins().f64const(0.0);
                        let ok = self.b.ins().fcmp(FloatCC::OrderedNotEqual, r, zero);
                        let plus = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, x, zero);
                        let ok = self.b.ins().bor(ok, plus);
                        self.or_else(ok, slow);
                        r
                    }
                };
                if ty == Ty::Num {
                    return V::Num(r);
                }
                let (i, ok) = self.exact_int(r);
                self.or_else(ok, slow);
                V::Int(i)
            }
            Known::Abs if ty == Ty::Int => {
                let x = self.int(a);
                let ok = self.b.ins().icmp_imm(IntCC::NotEqual, x, i64::from(i32::MIN));
                self.or_else(ok, slow);
                V::Int(self.b.ins().iabs(x))
            }
            Known::Abs => {
                let x = self.num(a);
                V::Num(self.b.ins().fabs(x))
            }
            Known::Sqrt => {
                let x = self.num(a);
                V::Num(self.b.ins().sqrt(x))
            }
            Known::Min | Known::Max if ty == Ty::Int => {
                let (x, y) = (self.int(a), self.int(b));
                let is_min = matches!(known, Known::Min);
                V::Int(if is_min { self.b.ins().smin(x, y) } else { self.b.ins().smax(x, y) })
            }
            Known::Min | Known::Max => {
                let (x, y) = (self.num(a), self.num(b));
                let is_min = matches!(known, Known::Min);
                V::Num(if is_min { self.b.ins().fmin(x, y) } else { self.b.ins().fmax(x, y) })
            }
            Known::Imul => {
                let (x, y) = (self.wrap(a), self.wrap(b));
                V::Int(self.b.ins().imul(x, y))
            }
            Known::TypedLen | Known::IterNext | Known::GeneratorNext | Known::MatchNext | Known::HelperNext => {
                V::Const(0)
            }
            Known::Of(f) => {
                let x = self.num(a);
                let f = self.b.ins().iconst(I64, f as *const () as i64);
                V::Num(self.call(Helper::Apply, &[f, x]))
            }
            Known::CharCode => {
                let home = self.home(self.stack.len() - 2);
                let (t, p) = self.words(this, home);
                let i = self.index(a, 0, slow).unwrap_or(t);
                let p = p.unwrap_or(t);
                let tag = self.tag_of(t);
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.text));
                self.or_else(ok, slow);
                if let Some((n, chars)) = self.flat_text(p, slow) {
                    let ok = self.b.ins().icmp(IntCC::UnsignedLessThan, i, n);
                    self.or_else(ok, slow);
                    let at = self.b.ins().iadd(chars, i);
                    return V::Int(self.b.ins().uload8(I32, raw(), at, 0));
                }
                let r = self.call(Helper::CharCode, &[t, p, i]);
                let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, r, 0);
                self.or_else(ok, slow);
                V::Int(self.b.ins().ireduce(I32, r))
            }
            Known::Push => {
                let top = self.stack.len() - 1;
                let (v, home) = (self.stack[top], self.home(top));
                let home_o = self.home(top - 1);
                let zero = self.b.ins().iconst(I64, 0);
                let Some(o) = self.as_object(this, home_o, slow) else { return V::Const(0) };
                let (a, b) = self.words(v, home);
                let vm = self.b.use_var(self.vm_ptr);
                let o = self.b.ins().uextend(I64, o);
                let r = self.call(Helper::Push, &[vm, o, a, b.unwrap_or(zero)]);
                let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, r, 0);
                self.or_else(ok, slow);
                V::Int(self.b.ins().ireduce(I32, r))
            }
        }
    }

    /// Calls the machine code of a function that is known.
    fn direct_call(&mut self, argc: usize, code: u64, callee: &Linked, is_new: bool) {
        let l = self.l;
        let (slowly, extra) = if is_new { (Helper::New, 1) } else { (Helper::Call, 2) };
        let at = self.stack.len() - argc - extra;
        let (f, this) = (self.stack[at], if is_new { V::Undefined } else { self.stack[at + 1] });
        let (params, locals) = (callee.code.params as usize, callee.code.locals as usize);
        if is_new {
            // The arguments go one place further up.
            self.quiet_below(argc);
            (0..self.locals.len()).for_each(|i| self.sync(i));
            (0..at + 1).for_each(|i| self.settle(i));
        } else {
            self.settle_all();
        }
        let state = (self.locals.clone(), self.stack.clone());
        let (slow, after, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(slow);
        let home = self.home(at);

        // Is it still the same function?
        let Some(f) = self.as_object(f, home, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.heavy(slowly, argc);
            self.after_step(argc + extra, 1);
            self.expect();
            return;
        };
        let object = self.object(f);
        let kind = self.b.ins().uload8(I32, mem(), object, l.kind);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, kind, i64::from(l.function));
        self.or_else(ok, slow);
        let closure = self.b.ins().load(I64, mem(), object, l.kind + l.boxed);
        let have = self.b.ins().load(I64, mem(), closure, l.code);
        let ok = self.b.ins().icmp_imm(IntCC::Equal, have, code as i64);
        self.or_else(ok, slow);
        let entry = std::ptr::from_ref(&callee.heat.entry) as i64;
        let entry = self.b.ins().iconst(I64, entry);
        let entry = self.b.ins().load(I64, mem(), entry, 0);
        self.or_else(entry, slow);
        if !is_new && !callee.code.strict && !callee.code.is_arrow() {
            match this {
                V::Obj(_) => {}
                V::Undefined | V::Null => {
                    let g = self.b.ins().iconst(I32, i64::from(self.vm.global.0 as i32));
                    let w = self.with_tag(l.obj, g);
                    self.store_words(home + 1, (w, None));
                }
                _ => {
                    let (w, _) = self.load_words(home + 1);
                    let tag = self.tag_of(w);
                    let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(l.obj));
                    self.or_else(ok, slow);
                }
            }
        }

        // Is there room, and time?
        let vm = self.b.use_var(self.vm_ptr);
        let budget = self.b.ins().load(I32, mem(), vm, l.budget);
        let budget = self.b.ins().iadd_imm(budget, -1);
        self.b.ins().store(mem(), budget, vm, l.budget);
        let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThan, budget, 0);
        self.or_else(ok, slow);
        let sp = self.b.ins().get_stack_pointer(I64);
        let floor = self.b.ins().load(I64, mem(), vm, l.floor);
        let ok = self.b.ins().icmp(IntCC::UnsignedGreaterThan, sp, floor);
        self.or_else(ok, slow);
        let n = self.b.ins().load(I64, mem(), vm, l.frames + l.vec_len);
        let limit = self.b.ins().load(I64, mem(), vm, l.frame_limit);
        let ok = self.b.ins().icmp(IntCC::UnsignedLessThan, n, limit);
        self.or_else(ok, slow);
        let old = self.b.use_var(self.offset);
        let offset = self.b.ins().iadd_imm(old, (home as i64 + 2) * 16);
        let room = std::ptr::from_ref(&callee.heat.room) as i64;
        let room = self.b.ins().iconst(I64, room);
        let room = self.b.ins().load(I64, mem(), room, 0);
        let end = self.b.ins().iadd(offset, room);
        let limit = self.b.ins().load(I64, mem(), vm, l.stack_limit);
        let ok = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, limit);
        self.or_else(ok, slow);

        // The frame of the function.
        let made = is_new.then(|| {
            let f = self.b.ins().uextend(I64, f);
            let o = self.call(Helper::MakeThis, &[vm, f]);
            let ok = self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, o, 0);
            self.or_else(ok, slow);
            let o = self.b.ins().ireduce(I32, o);
            for i in (0..argc).rev() {
                let v = self.stack[at + 1 + i];
                if i >= params {
                    if v == V::Mem {
                        self.release(home + 1 + i);
                    }
                    continue;
                }
                let (a, b) = self.words(v, home + 1 + i);
                if let (true, Some(b)) = (v.ty() == Ty::Any && v != V::Mem, b) {
                    self.retain((a, b));
                }
                self.store_words(home + 2 + i, (a, b));
            }
            let w = self.with_tag(l.obj, o);
            self.store_words(home + 1, (w, None));
            o
        });
        for i in params..argc {
            if !is_new && self.stack[at + 2 + i] == V::Mem {
                self.release(home + 2 + i);
            }
        }
        let undefined = self.b.ins().iconst(I64, i64::from(l.undefined));
        for i in argc.min(params)..locals {
            self.store_words(home + 2 + i, (undefined, None));
        }
        let frames = self.b.ins().load(I64, mem(), vm, l.frames + l.vec_ptr);
        let bytes = self.b.ins().imul_imm(n, l.frame_size);
        let frame = self.b.ins().iadd(frames, bytes);
        let zero = self.b.ins().iconst(I64, 0);
        for i in 0..8 {
            self.b.ins().store(mem(), zero, frame, i * 8);
        }
        let pc = self.b.ins().iconst(I64, self.pc as i64 + 1);
        self.b.ins().store(mem(), pc, frame, l.frame_pc - l.frame_size as i32);
        let linked = self.b.ins().iconst(I64, std::ptr::from_ref(callee) as i64);
        self.b.ins().store(mem(), linked, frame, l.frame_code);
        let base = self.b.ins().ushr_imm(offset, 4);
        self.b.ins().store(mem(), base, frame, l.frame_base);
        self.b.ins().store(mem(), f, frame, l.frame_function);
        if is_new {
            let one = self.b.ins().iconst(I32, 1);
            self.b.ins().store(mem(), one, frame, l.frame_target);
            self.b.ins().store(mem(), f, frame, l.frame_target + 4);
        }
        let more = self.b.ins().iadd_imm(n, 1);
        self.b.ins().store(mem(), more, vm, l.frames + l.vec_len);
        self.b.ins().store(mem(), base, vm, l.base);
        self.b.ins().store(mem(), zero, vm, l.pc);
        let height = self.b.ins().iadd_imm(base, locals as i64);
        self.b.ins().store(mem(), height, vm, l.stack + l.vec_len);
        let captures = self.b.ins().load(I64, mem(), closure, l.captures);

        let sig = self.entry_signature();
        let call = self.b.ins().call_indirect(sig, entry, &[vm, offset, zero, captures]);
        let r = self.b.inst_results(call)[0];
        self.reload_frame();
        let ok = self.b.ins().icmp_imm(IntCC::Equal, r, DONE);
        let (good, rest) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(rest);
        self.b.ins().brif(ok, good, &[], rest, &[]);

        // It stopped in the middle: the interpreter finishes it.
        self.b.switch_to_block(rest);
        let none = self.b.ins().iconst(I64, 0);
        let r = self.call(Helper::Finish, &[vm, none, r]);
        self.fail_if(r);
        self.reload_frame();
        self.b.ins().jump(after, &[]);

        self.b.switch_to_block(good);
        self.b.ins().store(mem(), n, vm, l.frames + l.vec_len);
        let base = self.b.ins().ushr_imm(old, 4);
        self.b.ins().store(mem(), base, vm, l.base);
        if this.ty() == Ty::Any {
            self.release(home + 1);
        }
        let a = self.b.ins().load(I64, mem(), vm, l.result);
        let b = self.b.ins().load(I64, mem(), vm, l.result + 8);
        self.stack.truncate(at);
        let want = if is_new { Some(Ty::Obj) } else { seen::one(self.note()) };
        let v = match want {
            Some(_) if is_new => {
                // What the constructor returns only counts if it is an object.
                let tag = self.tag_of(a);
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(l.obj));
                self.let_go((a, b));
                let r = self.high(a);
                let made = made.unwrap_or(r);
                V::Obj(self.b.ins().select(ok, r, made))
            }
            Some(t) => {
                let tag = self.tag_of(a);
                let want = i64::from(self.tag(t));
                let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, want);
                let (yes, no) = (self.b.create_block(), self.b.create_block());
                self.b.set_cold_block(no);
                self.b.ins().brif(ok, yes, &[], no, &[]);
                self.b.switch_to_block(no);
                self.store_words(home, (a, Some(b)));
                self.b.ins().jump(after, &[]);
                self.b.switch_to_block(yes);
                self.unpack(t, a, b)
            }
            None => {
                self.store_words(home, (a, Some(b)));
                V::Mem
            }
        };
        let out = match v {
            V::Num(v) => Some((self.b.append_block_param(done, F64), v)),
            V::Bool(v) | V::Obj(v) => Some((self.b.append_block_param(done, I32), v)),
            _ => None,
        };
        let args: Vec<_> = out.iter().map(|o| o.1.into()).collect();
        self.b.ins().jump(done, &args);
        let result = (self.locals.clone(), self.stack.clone());

        self.b.switch_to_block(slow);
        (self.locals, self.stack) = state;
        self.heavy(slowly, argc);
        self.after_step(argc + extra, 1);
        self.b.ins().jump(after, &[]);

        // The result is in memory.
        self.b.switch_to_block(after);
        self.expect();
        let i = self.stack.len() - 1;
        let args: Vec<_> = match self.stack[i] {
            V::Num(v) | V::Bool(v) | V::Obj(v) => vec![v.into()],
            _ => Vec::new(),
        };
        self.b.ins().jump(done, &args);
        self.b.switch_to_block(done);
        (self.locals, self.stack) = result;
        self.stack.push(match (v, out) {
            (V::Num(_), Some((p, _))) => V::Num(p),
            (V::Bool(_), Some((p, _))) => V::Bool(p),
            (V::Obj(_), Some((p, _))) => V::Obj(p),
            (v, _) => v,
        });
    }

    fn entry_signature(&mut self) -> SigRef {
        if let Some((_, s)) = self.sigs.iter().find(|s| s.0 == usize::MAX) {
            return *s;
        }
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend([I64; 4].map(AbiParam::new));
        sig.returns.push(AbiParam::new(I64));
        let r = self.b.import_signature(sig);
        self.sigs.push((usize::MAX, r));
        r
    }

    /// Hands the top over to whoever called the function.
    fn finish(&mut self) {
        let top = self.stack.len() - 1;
        let (v, home) = (self.stack[top], self.home(top));
        let (a, b) = self.words(v, home);
        if let (true, Some(b)) = (v.ty() == Ty::Any && v != V::Mem, b) {
            self.retain((a, b));
        }
        let vm = self.b.use_var(self.vm_ptr);
        self.b.ins().store(mem(), a, vm, self.l.result);
        if let Some(b) = b {
            self.b.ins().store(mem(), b, vm, self.l.result + 8);
        }
        self.stack.pop();
        // Nothing of the frame is left.
        while !self.stack.is_empty() {
            self.drop_top();
        }
        for i in 0..self.locals.len() {
            if self.locals[i].v == V::Mem {
                self.release(i);
            }
        }
        self.locals.clear();
        self.store_height();
        let code = self.b.ins().iconst(I64, DONE);
        self.b.ins().return_(&[code]);
    }

    /// Whether the loop on top goes over a plain list.
    fn is_counting(&self) -> bool {
        let n = self.stack.len();
        self.stack[n - 1].is_number()
            && self.stack[n - 2].ty() == Ty::Obj
            && self.note() & seen::TYPED == 0
            && self.note() & !seen::TYPED != 0
    }

    /// Where the next element of the list is, and whether there is one. For
    /// `IterStep`, where there usually is, it is made sure of that.
    fn next_element(&mut self) -> (Value, Value) {
        let l = self.l;
        let n = self.stack.len();
        let o = self.int(self.stack[n - 2]);
        let i = match self.stack[n - 1] {
            V::Num(f) => self.b.ins().fcvt_to_sint_sat(I64, f),
            v => {
                let i = self.int(v);
                self.b.ins().sextend(I64, i)
            }
        };
        let object = self.object(o);
        let items = self.b.ins().load(I64, mem(), object, l.kind + l.list + l.vec_ptr);
        let len = self.b.ins().load(I64, mem(), object, l.kind + l.list + l.vec_len);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, i, len);
        if matches!(self.ops[self.pc], Op::IterStep) {
            self.guard(more);
        }
        let i = self.b.ins().ishl_imm(i, 4);
        (self.b.ins().iadd(items, i), more)
    }

    /// Puts the element there on top, and counts on.
    fn take_element(&mut self, at: Value) {
        let (a, b) = (self.b.ins().load(I64, mem(), at, 0), self.b.ins().load(I64, mem(), at, 8));
        let tag = self.tag_of(a);
        let t = seen::one(self.note());
        let ok = match t {
            Some(t) => {
                let want = i64::from(self.tag(t));
                self.b.ins().icmp_imm(IntCC::Equal, tag, want)
            }
            None => self.b.ins().icmp_imm(IntCC::NotEqual, tag, i64::from(self.l.empty)),
        };
        self.guard(ok);
        let n = self.stack.len();
        self.stack[n - 1] = match self.stack[n - 1] {
            V::Const(k) => V::Const(k + 1),
            // There are never that many elements.
            V::Int(k) => V::Int(self.b.ins().iadd_imm(k, 1)),
            k => {
                let (k, one) = (self.num(k), self.b.ins().f64const(1.0));
                V::Num(self.b.ins().fadd(k, one))
            }
        };
        let v = self.unpack(t.unwrap_or(Ty::Any), a, b);
        self.push(v);
        if v.ty() == Ty::Any {
            self.settle(n);
        }
    }

    /// The interpreter always leaves this type here.
    fn known(&mut self, t: Ty) {
        let i = self.stack.len() - 1;
        let home = self.home(i);
        let (a, b) = self.load_words(home);
        self.stack[i] = self.unpack(t, a, b);
    }

    fn this_prop(&mut self, i: u32) {
        self.read(0, |s, slow| {
            let f = s.b.use_var(s.frame);
            let (a, b) = (s.b.ins().load(I64, mem(), f, -16), s.b.ins().load(I64, mem(), f, -8));
            s.property(V::Pair(a, b), 0, i, slow)
        });
    }

    /// Adds a small number to the top of the stack.
    fn plus(&mut self, d: i32) -> bool {
        let top = self.stack.len() - 1;
        let v = self.stack[top];
        if !v.is_number() && (v.ty() != Ty::Any || self.note() & seen::OTHER != 0) {
            return false;
        }
        // The interpreter starts this instruction without the copy.
        let is_step = matches!(self.ops[self.pc], Op::Step(_));
        let state = self.stack.clone();
        if !is_step {
            self.stack.pop();
        }
        let v = if v.is_number() {
            v
        } else {
            let home = self.home(top);
            let (a, b) = self.words(v, home);
            let tag = self.tag_of(a);
            let ok = self.b.ins().icmp_imm(IntCC::Equal, tag, i64::from(self.l.num));
            self.guard(ok);
            let zero = self.b.ins().iconst(I64, 0);
            V::Num(self.b.ins().bitcast(F64, mem_cast(), b.unwrap_or(zero)))
        };
        let r = match v {
            V::Const(n) if n.checked_add(d).is_some() => V::Const(n + d),
            V::Const(_) | V::Int(_) if self.note() & seen::WIDE == 0 => {
                let (x, y) = (self.int(v), self.b.ins().iconst(I32, i64::from(d)));
                let (r, over) = self.b.ins().sadd_overflow(x, y);
                let e = self.exit(self.pc, WRONG);
                let next = self.b.create_block();
                self.b.ins().brif(over, e, &[], next, &[]);
                self.b.switch_to_block(next);
                V::Int(r)
            }
            v => {
                let (x, y) = (self.num(v), self.b.ins().f64const(f64::from(d)));
                V::Num(self.b.ins().fadd(x, y))
            }
        };
        self.stack = state;
        self.stack[top] = r;
        true
    }
}

/// Bytes of a buffer lie anywhere.
/// The bytes of typed arrays and texts, where nothing else is.
fn raw() -> MemFlags {
    MemFlags::new().with_notrap().with_alias_region(Some(AliasRegion::Heap))
}

fn mem_cast() -> MemFlags {
    MemFlags::new()
}
