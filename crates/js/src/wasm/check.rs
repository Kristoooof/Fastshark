//! Checks that functions keep to the types. The translation trusts what
//! passed here.

use super::ops::{BlockType, FD, Op, access, lanes, letter, next, signature};
use super::read::{MAX_LOCALS, Module, Reader};
use super::types::ValType::{self, *};
use super::{Checked, Wrong};
use std::ops::Range;

/// All functions of a module, with several threads if there are many.
/// `counted` tells whether the number of data segments was announced.
pub fn functions(m: &Module, counted: bool) -> Checked<()> {
    let size: usize = m.code.iter().map(Range::len).sum();
    let threads = if size < 200_000 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get().min(8)) };
    let one = |i: usize| {
        function(m, i, counted).map_err(|w| Wrong {
            what: format!("Compiling function #{} failed: {}", m.imported_funcs + i, w.what),
            at: w.at,
        })
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let some = || {
        loop {
            let from = next.fetch_add(64, std::sync::atomic::Ordering::Relaxed);
            if from >= m.code.len() {
                return Ok(());
            }
            (from..(from + 64).min(m.code.len())).try_for_each(one)?;
        }
    };
    if threads == 1 {
        return some();
    }
    std::thread::scope(|s| {
        let all: Vec<_> = (0..threads).map(|_| s.spawn(some)).collect();
        let bad = all.into_iter().filter_map(|t| t.join().ok()?.err());
        bad.min_by_key(|w| w.at).map_or(Ok(()), Err)
    })
}

/// The variables of a function: parameters first.
pub fn locals(m: &Module, i: usize, r: &mut Reader) -> Checked<Vec<ValType>> {
    let t = m.func_type((m.imported_funcs + i) as u32);
    let mut all = t.params.to_vec();
    for _ in 0..r.u32()? {
        let (n, t) = (r.u32()?, r.val_type()?);
        if n as usize + all.len() > MAX_LOCALS as usize {
            return r.wrong("local count too large");
        }
        all.resize(all.len() + n as usize, t);
    }
    Ok(all)
}

#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Body,
    Block,
    Loop,
    If,
    Else,
    Try,
    Catch,
    CatchAll,
}

struct Control {
    kind: Frame,
    takes: Vec<ValType>,
    gives: Vec<ValType>,
    height: usize,
    /// What follows never runs.
    dead: bool,
}

struct Body<'a> {
    m: &'a Module,
    locals: Vec<ValType>,
    /// `None` is a value that never exists.
    stack: Vec<Option<ValType>>,
    controls: Vec<Control>,
    at: usize,
}

fn name(t: Option<ValType>) -> &'static str {
    t.map_or("anything", ValType::name)
}

impl Body<'_> {
    fn wrong<T>(&self, what: impl Into<String>) -> Checked<T> {
        Err(Wrong { what: what.into(), at: self.at })
    }

    fn control(&self) -> Checked<&Control> {
        self.controls.last().ok_or(Wrong { what: "operators remaining after end of function".into(), at: self.at })
    }

    fn push(&mut self, t: ValType) {
        self.stack.push(Some(t));
    }

    fn pop_any(&mut self) -> Checked<Option<ValType>> {
        let c = self.control()?;
        if self.stack.len() == c.height {
            return if c.dead { Ok(None) } else { self.wrong("not enough arguments on the stack") };
        }
        Ok(self.stack.pop().flatten())
    }

    fn pop(&mut self, want: ValType) -> Checked<()> {
        let have = self.pop_any()?;
        if have.is_some_and(|h| h != want) {
            return self.wrong(format!(
                "type error: expected type {}, found value of type {}",
                want.name(),
                name(have)
            ));
        }
        Ok(())
    }

    fn pops(&mut self, all: &[ValType]) -> Checked<()> {
        all.iter().rev().try_for_each(|t| self.pop(*t))
    }

    fn pushes(&mut self, all: &[ValType]) {
        self.stack.extend(all.iter().map(|t| Some(*t)));
    }

    fn enter(&mut self, kind: Frame, takes: Vec<ValType>, gives: Vec<ValType>) {
        let height = self.stack.len();
        self.pushes(&takes);
        self.controls.push(Control { kind, takes, gives, height, dead: false });
    }

    fn leave(&mut self) -> Checked<Control> {
        let gives = self.control()?.gives.clone();
        self.pops(&gives)?;
        if self.stack.len() != self.control()?.height {
            return self.wrong("values remaining on stack at end of block");
        }
        Ok(self.controls.pop().expect("looked at above"))
    }

    fn dead(&mut self) {
        if let Some(c) = self.controls.last_mut() {
            c.dead = true;
            self.stack.truncate(c.height);
        }
    }

    /// What a jump to a label takes along.
    fn label(&self, n: u32) -> Checked<Vec<ValType>> {
        let i = self.controls.len().checked_sub(1 + n as usize);
        let Some(c) = i.and_then(|i| self.controls.get(i)) else {
            return self.wrong(format!("invalid branch depth: {n}"));
        };
        Ok(if c.kind == Frame::Loop { c.takes.clone() } else { c.gives.clone() })
    }

    fn block(&self, t: BlockType) -> Checked<(Vec<ValType>, Vec<ValType>)> {
        Ok(match t {
            BlockType::Empty => (Vec::new(), Vec::new()),
            BlockType::Value(t) => (Vec::new(), vec![t]),
            BlockType::Of(n) => match self.m.types.get(n as usize) {
                Some(t) => (t.params.to_vec(), t.results.to_vec()),
                None => return self.wrong(format!("block type index {n} is not a signature definition")),
            },
        })
    }

    fn local(&self, n: u32) -> Checked<ValType> {
        self.locals.get(n as usize).copied().map_or_else(|| self.wrong(format!("invalid local index: {n}")), Ok)
    }

    fn table(&self, n: u32) -> Checked<(ValType, ValType)> {
        match self.m.tables.get(n as usize) {
            Some((t, _)) => Ok((t.of, t.limits.index())),
            None => self.wrong(format!("table index {n} out of range")),
        }
    }

    /// The type of the addresses of a memory.
    fn memory(&self, n: u32) -> Checked<ValType> {
        match self.m.memories.get(n as usize) {
            Some(l) => Ok(l.index()),
            None => self.wrong(format!("memory index {n} exceeds number of declared memories")),
        }
    }

    fn place(&self, code: u32, p: &super::ops::Place) -> Checked<ValType> {
        let size = access(code).1;
        if p.align > size.trailing_zeros() {
            return self.wrong(format!("invalid alignment; expected maximum alignment is {}", size.trailing_zeros()));
        }
        let t = self.memory(p.memory)?;
        if t == I32 && p.offset > u64::from(u32::MAX) {
            return self.wrong("offset out of range");
        }
        Ok(t)
    }

    fn tag(&self, n: u32) -> Checked<Vec<ValType>> {
        match self.m.tags.get(n as usize) {
            Some(t) => Ok(self.m.types[*t as usize].params.to_vec()),
            None => self.wrong(format!("Invalid tag index: {n}")),
        }
    }

    fn called(&self, f: u32) -> Checked<(Vec<ValType>, Vec<ValType>)> {
        if f as usize >= self.m.funcs.len() {
            return self.wrong(format!("function index #{f} is out of bounds"));
        }
        let t = self.m.func_type(f);
        Ok((t.params.to_vec(), t.results.to_vec()))
    }

    fn indirect(&mut self, of: u32, table: u32) -> Checked<(Vec<ValType>, Vec<ValType>)> {
        let (kind, index) = self.table(table)?;
        if kind != Func {
            return self.wrong("call_indirect: immediate table is not of function type");
        }
        let Some(t) = self.m.types.get(of as usize) else { return self.wrong(format!("invalid type index: {of}")) };
        self.pop(index)?;
        Ok((t.params.to_vec(), t.results.to_vec()))
    }

    /// A call after which the function is over.
    fn last_call(&mut self, (takes, gives): (Vec<ValType>, Vec<ValType>)) -> Checked<()> {
        if self.controls.first().is_none_or(|c| c.gives != gives) {
            return self.wrong("tail call type error");
        }
        self.pops(&takes)?;
        self.dead();
        Ok(())
    }

    fn step(&mut self, op: Op) -> Checked<()> {
        match op {
            Op::Unreachable => self.dead(),
            Op::Nop => {}
            Op::Block(t) | Op::Loop(t) | Op::Try(t) => {
                let kind = match op {
                    Op::Block(_) => Frame::Block,
                    Op::Loop(_) => Frame::Loop,
                    _ => Frame::Try,
                };
                let (takes, gives) = self.block(t)?;
                self.pops(&takes)?;
                self.enter(kind, takes, gives);
            }
            Op::If(t) => {
                self.pop(I32)?;
                let (takes, gives) = self.block(t)?;
                self.pops(&takes)?;
                self.enter(Frame::If, takes, gives);
            }
            Op::Else => {
                let c = self.leave()?;
                if c.kind != Frame::If {
                    return self.wrong("else does not match an if");
                }
                self.enter(Frame::Else, c.takes, c.gives);
            }
            Op::End => {
                let c = self.leave()?;
                if c.kind == Frame::If && c.takes != c.gives {
                    return self.wrong("type error in fallthru of one-armed if");
                }
                self.pushes(&c.gives);
            }
            Op::Catch(tag) => {
                let c = self.leave()?;
                if !matches!(c.kind, Frame::Try | Frame::Catch) {
                    return self.wrong("catch does not match a try");
                }
                let got = self.tag(tag)?;
                self.enter(Frame::Catch, Vec::new(), c.gives);
                self.pushes(&got);
            }
            Op::CatchAll => {
                let c = self.leave()?;
                if !matches!(c.kind, Frame::Try | Frame::Catch) {
                    return self.wrong("catch-all does not match a try");
                }
                self.enter(Frame::CatchAll, Vec::new(), c.gives);
            }
            Op::Delegate(n) => {
                let c = self.leave()?;
                if c.kind != Frame::Try {
                    return self.wrong("delegate does not match a try");
                }
                if n as usize >= self.controls.len() {
                    return self.wrong(format!("invalid branch depth: {n}"));
                }
                self.pushes(&c.gives);
            }
            Op::Rethrow(n) => {
                let i = self.controls.len().checked_sub(1 + n as usize);
                if !i.is_some_and(|i| matches!(self.controls[i].kind, Frame::Catch | Frame::CatchAll)) {
                    return self.wrong("rethrow not targeting catch or catch-all");
                }
                self.dead();
            }
            Op::Throw(tag) => {
                let takes = self.tag(tag)?;
                self.pops(&takes)?;
                self.dead();
            }
            Op::ThrowRef => {
                self.pop(Exn)?;
                self.dead();
            }
            Op::TryTable(t, all) => {
                let (takes, gives) = self.block(t)?;
                self.pops(&takes)?;
                for c in &all {
                    let mut got = c.tag.map_or(Ok(Vec::new()), |t| self.tag(t))?;
                    if c.whole {
                        got.push(Exn);
                    }
                    if self.label(c.label)? != got {
                        return self.wrong("type error in catch clause");
                    }
                }
                self.enter(Frame::Block, takes, gives);
            }
            Op::Br(n) => {
                let l = self.label(n)?;
                self.pops(&l)?;
                self.dead();
            }
            Op::BrIf(n) => {
                self.pop(I32)?;
                let l = self.label(n)?;
                self.pops(&l)?;
                self.pushes(&l);
            }
            Op::BrTable(all, last) => {
                self.pop(I32)?;
                let l = self.label(last)?;
                for n in all {
                    let one = self.label(n)?;
                    if one.len() != l.len() {
                        return self.wrong("br_table: label arity inconsistent");
                    }
                    let mut had = Vec::new();
                    for t in one.iter().rev() {
                        had.push(self.pop_any()?);
                        if had.last().copied().flatten().is_some_and(|h| h != *t) {
                            return self.wrong("type error in branch");
                        }
                    }
                    self.stack.extend(had.into_iter().rev());
                }
                self.pops(&l)?;
                self.dead();
            }
            Op::BrOnNull(n) => {
                let r = self.pop_ref()?;
                let l = self.label(n)?;
                self.pops(&l)?;
                self.pushes(&l);
                self.stack.push(r);
            }
            Op::BrOnNonNull(n) => {
                let r = self.pop_ref()?;
                let mut l = self.label(n)?;
                let last = l.pop();
                if last.is_none_or(|t| !t.is_ref() || r.is_some_and(|r| r != t)) {
                    return self.wrong("type error in br_on_non_null");
                }
                self.pops(&l)?;
                self.pushes(&l);
            }
            Op::Return => {
                let gives = self.controls[0].gives.clone();
                self.pops(&gives)?;
                self.dead();
            }
            Op::Call(f) => {
                let (takes, gives) = self.called(f)?;
                self.pops(&takes)?;
                self.pushes(&gives);
            }
            Op::CallIndirect { of, table } => {
                let (takes, gives) = self.indirect(of, table)?;
                self.pops(&takes)?;
                self.pushes(&gives);
            }
            Op::ReturnCall(f) => {
                let t = self.called(f)?;
                self.last_call(t)?;
            }
            Op::ReturnCallIndirect { of, table } => {
                let t = self.indirect(of, table)?;
                self.last_call(t)?;
            }
            Op::Drop => drop(self.pop_any()?),
            Op::Select(None) => {
                self.pop(I32)?;
                let (a, b) = (self.pop_any()?, self.pop_any()?);
                if [a, b].iter().flatten().any(|t| t.is_ref()) {
                    return self.wrong("select without type is restricted to number and simd types");
                }
                if a.is_some() && b.is_some() && a != b {
                    return self.wrong("type error in select");
                }
                self.stack.push(a.or(b));
            }
            Op::Select(Some(t)) => {
                self.pops(&[t, t, I32])?;
                self.push(t);
            }
            Op::LocalGet(n) => {
                let t = self.local(n)?;
                self.push(t);
            }
            Op::LocalSet(n) => self.pop(self.local(n)?)?,
            Op::LocalTee(n) => {
                let t = self.local(n)?;
                self.pop(t)?;
                self.push(t);
            }
            Op::GlobalGet(n) | Op::GlobalSet(n) => {
                let Some((t, _)) = self.m.globals.get(n as usize) else {
                    return self.wrong(format!("Invalid global index: {n}"));
                };
                let t = *t;
                if matches!(op, Op::GlobalGet(_)) {
                    self.push(t.of);
                } else if t.mutable {
                    self.pop(t.of)?;
                } else {
                    return self.wrong(format!("immutable global #{n} cannot be assigned"));
                }
            }
            Op::TableGet(n) => {
                let (of, i) = self.table(n)?;
                self.pop(i)?;
                self.push(of);
            }
            Op::TableSet(n) => {
                let (of, i) = self.table(n)?;
                self.pops(&[i, of])?;
            }
            Op::Load(code, p) => {
                let i = self.place(code, &p)?;
                self.pop(i)?;
                self.push(access(code).0);
            }
            Op::Store(code, p) => {
                let i = self.place(code, &p)?;
                self.pops(&[i, access(code).0])?;
            }
            Op::LoadLane(code, p, lane) | Op::StoreLane(code, p, lane) => {
                let i = self.place(code, &p)?;
                if lane >= lanes(code) {
                    return self.wrong("invalid lane index");
                }
                self.pops(&[i, V128])?;
                if matches!(op, Op::LoadLane(..)) {
                    self.push(V128);
                }
            }
            Op::MemorySize(n) => {
                let t = self.memory(n)?;
                self.push(t);
            }
            Op::MemoryGrow(n) => {
                let t = self.memory(n)?;
                self.pop(t)?;
                self.push(t);
            }
            Op::I32Const(_) => self.push(I32),
            Op::I64Const(_) => self.push(I64),
            Op::F32Const(_) => self.push(F32),
            Op::F64Const(_) => self.push(F64),
            Op::V128Const(_) => self.push(V128),
            Op::RefNull(t) => self.push(t),
            Op::RefIsNull => {
                self.pop_ref()?;
                self.push(I32);
            }
            Op::RefAsNonNull => {
                let r = self.pop_ref()?;
                self.stack.push(r);
            }
            Op::RefFunc(f) => {
                if f as usize >= self.m.funcs.len() {
                    return self.wrong(format!("function index #{f} is out of bounds"));
                }
                if !self.m.declared.contains(&f) {
                    return self.wrong(format!("undeclared reference to function #{f}"));
                }
                self.push(Func);
            }
            Op::MemoryInit { data, memory } => {
                let i = self.memory(memory)?;
                self.data(data)?;
                self.pops(&[i, I32, I32])?;
            }
            Op::DataDrop(d) => self.data(d)?,
            Op::MemoryCopy { to, from } => {
                let (a, b) = (self.memory(to)?, self.memory(from)?);
                self.pops(&[a, b, if a == b { a } else { I32 }])?;
            }
            Op::MemoryFill(n) => {
                let i = self.memory(n)?;
                self.pops(&[i, I32, i])?;
            }
            Op::TableInit { elem, table } => {
                let (of, i) = self.table(table)?;
                if self.elem(elem)? != of {
                    return self.wrong("table and element segment have different types");
                }
                self.pops(&[i, I32, I32])?;
            }
            Op::ElemDrop(n) => drop(self.elem(n)?),
            Op::TableCopy { to, from } => {
                let ((a, i), (b, j)) = (self.table(to)?, self.table(from)?);
                if a != b {
                    return self.wrong("tables have different types");
                }
                self.pops(&[i, j, if i == j { i } else { I32 }])?;
            }
            Op::TableGrow(n) => {
                let (of, i) = self.table(n)?;
                self.pops(&[of, i])?;
                self.push(i);
            }
            Op::TableSize(n) => {
                let (_, i) = self.table(n)?;
                self.push(i);
            }
            Op::TableFill(n) => {
                let (of, i) = self.table(n)?;
                self.pops(&[i, of, i])?;
            }
            Op::Plain(code) => {
                let Some((takes, gives)) = signature(code) else { return self.wrong("invalid opcode") };
                for c in takes.chars().rev() {
                    self.pop(letter(c))?;
                }
                self.push(letter(gives));
            }
            Op::Shuffle(l) => {
                if l.iter().any(|i| *i >= 32) {
                    return self.wrong("invalid shuffle mask");
                }
                self.pops(&[V128, V128])?;
                self.push(V128);
            }
            Op::Lane(code, lane) => {
                if lane >= lanes(code) {
                    return self.wrong("invalid lane index");
                }
                let (one, takes) = match code - FD {
                    21 | 22 | 24 | 25 | 27 => (I32, false),
                    23 | 26 | 28 => (I32, true),
                    n @ (29 | 30) => (I64, n == 30),
                    n @ (31 | 32) => (F32, n == 32),
                    n => (F64, n == 34),
                };
                if takes {
                    self.pops(&[V128, one])?;
                    self.push(V128);
                } else {
                    self.pop(V128)?;
                    self.push(one);
                }
            }
        }
        Ok(())
    }

    fn pop_ref(&mut self) -> Checked<Option<ValType>> {
        let t = self.pop_any()?;
        if t.is_some_and(|t| !t.is_ref()) { self.wrong("expected a reference") } else { Ok(t) }
    }

    fn data(&self, n: u32) -> Checked<()> {
        if n as usize >= self.m.datas.len() { self.wrong(format!("invalid data segment index: {n}")) } else { Ok(()) }
    }

    fn elem(&self, n: u32) -> Checked<ValType> {
        match self.m.elems.get(n as usize) {
            Some(e) => Ok(e.of),
            None => self.wrong(format!("invalid element segment index: {n}")),
        }
    }
}

fn function(m: &Module, i: usize, counted: bool) -> Checked<()> {
    let code = m.code[i].clone();
    let mut r = Reader::new(&m.bytes[code.clone()], code.start);
    let locals = locals(m, i, &mut r)?;
    let mut b = Body { m, locals, stack: Vec::new(), controls: Vec::new(), at: r.at() };
    let gives = m.func_type((m.imported_funcs + i) as u32).results.to_vec();
    b.enter(Frame::Body, Vec::new(), gives);
    while !r.is_done() {
        b.at = r.at();
        let op = next(&mut r)?;
        if !counted && matches!(op, Op::MemoryInit { .. } | Op::DataDrop(_)) {
            return b.wrong("data count section required");
        }
        b.step(op)?;
    }
    if b.controls.is_empty() { Ok(()) } else { r.wrong("function body must end with \"end\" opcode") }
}
