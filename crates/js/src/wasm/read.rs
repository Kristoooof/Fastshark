//! Reads modules. Everything in them may be nonsense.

use super::ops::{BlockType, Op, Place, next};
use super::types::{FuncType, GlobalType, Limits, MAX_PAGES, MAX_TABLE, TableType, ValType};
use super::{Checked, Wrong, check};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

const MAX_SIZE: usize = 1 << 30;
const MAX_TYPES: usize = 1_000_000;
const MAX_FUNCTIONS: usize = 1_000_000;
const MAX_NAMES: usize = 1_000_000;
const MAX_SEGMENTS: usize = 10_000_000;
pub const MAX_LOCALS: u32 = 50_000;
const MAX_VALUES: usize = 1000;
const MAX_BODY: usize = 7_654_321;

pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    /// Where `bytes` begin in the module.
    base: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], base: usize) -> Reader<'a> {
        Reader { bytes, at: 0, base }
    }

    pub fn at(&self) -> usize {
        self.base + self.at
    }

    pub fn is_done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    pub fn wrong<T>(&self, what: impl Into<String>) -> Checked<T> {
        Err(Wrong { what: what.into(), at: self.at() })
    }

    pub fn byte(&mut self) -> Checked<u8> {
        let Some(b) = self.bytes.get(self.at) else { return self.wrong("unexpected end") };
        self.at += 1;
        Ok(*b)
    }

    pub fn take(&mut self, n: usize) -> Checked<&'a [u8]> {
        let Some(b) = self.bytes[self.at..].get(..n) else { return self.wrong("unexpected end") };
        self.at += n;
        Ok(b)
    }

    pub fn array<const N: usize>(&mut self) -> Checked<[u8; N]> {
        let b = self.take(N)?;
        Ok(std::array::from_fn(|i| b[i]))
    }

    /// A number in pieces of seven bits. The last piece must fit.
    fn leb(&mut self, bits: u32, signed: bool) -> Checked<i64> {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let b = self.byte()?;
            v |= u64::from(b & 127) << shift;
            let left = bits - shift;
            if left <= 7 {
                // What is above has to repeat the sign.
                let over = if signed { (b << 1) as i8 >> left.min(7) } else { (u32::from(b) >> left) as i8 };
                let ok = if signed { over == 0 || over == -1 } else { over == 0 };
                if b & 128 != 0 {
                    return self.wrong("integer representation too long");
                }
                if !ok {
                    return self.wrong("integer too large");
                }
            }
            shift += 7;
            if b & 128 == 0 {
                let unused = 64 - shift.min(64);
                return Ok(if signed { (v << unused) as i64 >> unused } else { v as i64 });
            }
        }
    }

    pub fn u32(&mut self) -> Checked<u32> {
        // Nearly all of them are short.
        if let Some(b @ 0..128) = self.bytes.get(self.at) {
            self.at += 1;
            return Ok(u32::from(*b));
        }
        self.leb(32, false).map(|v| v as u32)
    }

    fn u64(&mut self) -> Checked<u64> {
        self.leb(64, false).map(|v| v as u64)
    }

    pub fn s32(&mut self) -> Checked<i32> {
        self.leb(32, true).map(|v| v as i32)
    }

    pub fn s64(&mut self) -> Checked<i64> {
        self.leb(64, true)
    }

    pub fn count(&mut self, max: usize, what: &str) -> Checked<usize> {
        let n = self.u32()? as usize;
        if n > max { self.wrong(format!("{what} count of {n} exceeds internal limit of {max}")) } else { Ok(n) }
    }

    pub fn text(&mut self) -> Checked<&'a str> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        std::str::from_utf8(b).or_else(|_| self.wrong("malformed UTF-8 encoding"))
    }

    fn val_type_of(&self, b: u8) -> Option<ValType> {
        Some(match b {
            0x7F => ValType::I32,
            0x7E => ValType::I64,
            0x7D => ValType::F32,
            0x7C => ValType::F64,
            0x7B => ValType::V128,
            0x70 => ValType::Func,
            0x6F => ValType::Extern,
            0x69 => ValType::Exn,
            _ => return None,
        })
    }

    pub fn val_type(&mut self) -> Checked<ValType> {
        let b = self.byte()?;
        if b == 0x63 {
            // `(ref null …)`
            return self.heap_type();
        }
        self.val_type_of(b).map_or_else(|| self.wrong(format!("invalid value type 0x{b:x}")), Ok)
    }

    pub fn ref_type(&mut self) -> Checked<ValType> {
        let t = self.val_type()?;
        if t.is_ref() { Ok(t) } else { self.wrong("malformed reference type") }
    }

    pub fn heap_type(&mut self) -> Checked<ValType> {
        let b = self.byte()?;
        match b {
            0x73 => Ok(ValType::Func),
            0x72 => Ok(ValType::Extern),
            0x74 => Ok(ValType::Exn),
            _ => match self.val_type_of(b).filter(|t| t.is_ref()) {
                Some(t) => Ok(t),
                None => self.wrong("unknown heap type"),
            },
        }
    }

    pub fn block_type(&mut self) -> Checked<BlockType> {
        let Some(b) = self.bytes.get(self.at).copied() else { return self.wrong("unexpected end") };
        if b == 0x40 {
            self.at += 1;
            return Ok(BlockType::Empty);
        }
        if b & 0xC0 == 0x40 {
            return self.val_type().map(BlockType::Value);
        }
        let n = self.leb(33, true)?;
        if n < 0 { self.wrong("invalid block type") } else { Ok(BlockType::Of(n as u32)) }
    }

    pub fn place(&mut self) -> Checked<Place> {
        let align = self.u32()?;
        if align >= 128 {
            return self.wrong("malformed memop flags");
        }
        let memory = if align & 64 != 0 { self.u32()? } else { 0 };
        Ok(Place { memory, offset: self.u64()?, align: align & 63 })
    }

    fn limits(&mut self) -> Checked<Limits> {
        let kind = self.byte()?;
        if kind > 7 || kind & 2 != 0 {
            let shared = kind <= 7;
            return self.wrong(if shared { "shared memories are not available" } else { "malformed limits flags" });
        }
        let wide = kind & 4 != 0;
        let mut one = || if wide { self.u64() } else { self.u32().map(u64::from) };
        let min = one()?;
        let max = if kind & 1 != 0 { Some(one()?) } else { None };
        if max.is_some_and(|m| m < min) {
            return self.wrong("size minimum must not be greater than maximum");
        }
        Ok(Limits { min, max, wide })
    }

    fn memory_type(&mut self) -> Checked<Limits> {
        let l = self.limits()?;
        let most = if l.wide { 1 << 48 } else { MAX_PAGES };
        if l.min > most || l.max.is_some_and(|m| m > most) {
            return self.wrong("memory size must be at most 65536 pages (4GiB)");
        }
        Ok(l)
    }

    fn table_type(&mut self) -> Checked<TableType> {
        let of = self.ref_type()?;
        let limits = self.limits()?;
        if limits.min > MAX_TABLE {
            return self.wrong("table size exceeds the limit");
        }
        Ok(TableType { of, limits, never_null: false })
    }

    fn global_type(&mut self) -> Checked<GlobalType> {
        let of = self.val_type()?;
        match self.byte()? {
            m @ 0..2 => Ok(GlobalType { of, mutable: m == 1 }),
            _ => self.wrong("malformed mutability"),
        }
    }
}

/// Something small that is known when a module begins to live.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128([u8; 16]),
    Global(u32),
    Null,
    Func(u32),
    /// `+`, `-`, `*` of the two values before.
    Plain(u32),
}

pub type Start = Box<[Step]>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Func(u32),
    Table(TableType),
    Memory(Limits),
    Global(GlobalType),
    Tag(u32),
}

pub struct Import {
    pub from: Box<str>,
    pub name: Box<str>,
    pub item: Item,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out {
    Func(u32),
    Table(u32),
    Memory(u32),
    Global(u32),
    Tag(u32),
}

/// When a segment goes to its place.
pub enum Mode {
    Passive,
    /// Table or memory, and where in it.
    Active(u32, Start),
    Declared,
}

pub struct Elem {
    pub mode: Mode,
    pub of: ValType,
    pub items: Vec<Start>,
}

pub struct Data {
    pub mode: Mode,
    pub bytes: Range<usize>,
}

#[derive(Default)]
pub struct Module {
    pub bytes: Arc<[u8]>,
    pub types: Vec<FuncType>,
    /// Numbers that are the same in the whole process.
    pub numbers: Vec<u32>,
    pub imports: Vec<Import>,
    /// The types of all functions, those from elsewhere first.
    pub funcs: Vec<u32>,
    pub tables: Vec<(TableType, Option<Start>)>,
    pub memories: Vec<Limits>,
    pub globals: Vec<(GlobalType, Option<Start>)>,
    /// Types of what goes along with exceptions.
    pub tags: Vec<u32>,
    pub exports: Vec<(Box<str>, Out)>,
    pub start: Option<u32>,
    pub elems: Vec<Elem>,
    pub datas: Vec<Data>,
    /// The code of own functions, with their variables.
    pub code: Vec<Range<usize>>,
    pub customs: Vec<(Box<str>, Range<usize>)>,
    pub imported_funcs: usize,
    /// Functions that `ref.func` may name.
    pub declared: HashSet<u32>,
    /// Calls may come back with an exception.
    pub throws: bool,
    pub made: super::run::Made,
}

impl Module {
    pub fn func_type(&self, f: u32) -> &FuncType {
        &self.types[self.funcs[f as usize] as usize]
    }

    /// Reads and checks a whole module.
    pub fn new(bytes: Arc<[u8]>) -> Checked<Module> {
        let mut m = Module { bytes: bytes.clone(), ..Module::default() };
        if bytes.is_empty() {
            return Err(Wrong { what: "BufferSource argument is empty".into(), at: 0 });
        }
        if bytes.len() > MAX_SIZE {
            return Err(Wrong { what: "module is too large".into(), at: 0 });
        }
        let r = &mut Reader::new(&bytes, 0);
        if r.take(4)? != b"\0asm" {
            return Err(Wrong { what: "expected magic word 00 61 73 6d".into(), at: 0 });
        }
        if r.take(4)? != [1, 0, 0, 0] {
            return Err(Wrong { what: "expected version 01 00 00 00".into(), at: 4 });
        }
        // Sections in the order in which they have to come.
        const ORDER: [u8; 13] = [1, 2, 3, 4, 5, 13, 6, 7, 8, 9, 12, 10, 11];
        let (mut last, mut counted) = (0, None);
        while !r.is_done() {
            let id = r.byte()?;
            let size = r.u32()? as usize;
            let base = r.at();
            let mut s = Reader::new(r.take(size)?, base);
            if id == 0 {
                let name = s.text()?;
                m.customs.push((name.into(), s.at()..base + size));
                continue;
            }
            let Some(rank) = ORDER.iter().position(|x| *x == id) else {
                return s.wrong(format!("unknown section code #0x{id:02x}"));
            };
            if rank < last {
                return s.wrong(format!("unexpected section <{id}>"));
            }
            last = rank + 1;
            m.section(id, &mut s, &mut counted)?;
            if !s.is_done() {
                return s.wrong("section was shorter than expected size");
            }
        }
        let own = m.funcs.len() - m.imported_funcs;
        if m.code.len() != own {
            return r.wrong(format!("function count is {own}, but code section is absent or differs"));
        }
        if counted.is_some_and(|n| n != m.datas.len()) {
            return r.wrong("data segments count does not match the data count section");
        }
        check::functions(&m, counted.is_some())?;
        m.made.prepare(m.code.len(), m.types.len());
        Ok(m)
    }

    fn section(&mut self, id: u8, s: &mut Reader, counted: &mut Option<usize>) -> Checked<()> {
        match id {
            1 => {
                for _ in 0..s.count(MAX_TYPES, "types")? {
                    let kind = s.byte()?;
                    if kind != 0x60 {
                        return s.wrong(format!("unknown type form: {kind}"));
                    }
                    let mut list = |what| {
                        let n = s.count(MAX_VALUES, what)?;
                        (0..n).map(|_| s.val_type()).collect::<Checked<Box<[ValType]>>>()
                    };
                    let t = FuncType { params: list("param")?, results: list("return")? };
                    self.numbers.push(t.number());
                    self.types.push(t);
                }
            }
            2 => {
                for _ in 0..s.count(MAX_NAMES, "imports")? {
                    let (from, name) = (s.text()?.into(), s.text()?.into());
                    let item = match s.byte()? {
                        0 => {
                            let t = self.type_index(s)?;
                            self.funcs.push(t);
                            self.imported_funcs += 1;
                            Item::Func(t)
                        }
                        1 => {
                            let t = s.table_type()?;
                            self.tables.push((t, None));
                            Item::Table(t)
                        }
                        2 => {
                            let t = s.memory_type()?;
                            self.memories.push(t);
                            Item::Memory(t)
                        }
                        3 => {
                            let t = s.global_type()?;
                            self.globals.push((t, None));
                            Item::Global(t)
                        }
                        4 => {
                            let t = self.tag(s)?;
                            Item::Tag(t)
                        }
                        _ => return s.wrong("malformed import kind"),
                    };
                    self.imports.push(Import { from, name, item });
                }
            }
            3 => {
                for _ in 0..s.count(MAX_FUNCTIONS, "functions")? {
                    let t = self.type_index(s)?;
                    self.funcs.push(t);
                }
            }
            4 => {
                for _ in 0..s.count(100_000, "table")? {
                    // With a value for its elements.
                    if s.bytes.get(s.at) == Some(&0x40) {
                        s.take(1)?;
                        if s.byte()? != 0 {
                            return s.wrong("malformed table");
                        }
                        let t = s.table_type()?;
                        let v = self.start_value(s, t.of)?;
                        self.tables.push((t, Some(v)));
                    } else {
                        self.tables.push((s.table_type()?, None));
                    }
                }
            }
            5 => {
                for _ in 0..s.count(100_000, "memory")? {
                    self.memories.push(s.memory_type()?);
                }
            }
            6 => {
                for _ in 0..s.count(1_000_000, "globals")? {
                    let t = s.global_type()?;
                    let v = self.start_value(s, t.of)?;
                    self.globals.push((t, Some(v)));
                }
            }
            7 => {
                let mut names = HashSet::new();
                for _ in 0..s.count(MAX_NAMES, "exports")? {
                    let name = s.text()?;
                    if !names.insert(name) {
                        return s.wrong(format!("Duplicate export name '{name}'"));
                    }
                    let (kind, i) = (s.byte()?, s.u32()?);
                    let (out, n) = match kind {
                        0 => (Out::Func(i), self.funcs.len()),
                        1 => (Out::Table(i), self.tables.len()),
                        2 => (Out::Memory(i), self.memories.len()),
                        3 => (Out::Global(i), self.globals.len()),
                        4 => (Out::Tag(i), self.tags.len()),
                        _ => return s.wrong("malformed export kind"),
                    };
                    if i as usize >= n {
                        return s.wrong(format!("export index {i} out of range"));
                    }
                    if kind == 0 {
                        self.declared.insert(i);
                    }
                    self.exports.push((name.into(), out));
                }
            }
            8 => {
                let f = s.u32()?;
                if f as usize >= self.funcs.len() {
                    return s.wrong("unknown start function");
                }
                if *self.func_type(f) != FuncType::default() {
                    return s.wrong("invalid start function: non-zero parameter or return count");
                }
                self.start = Some(f);
            }
            9 => {
                for _ in 0..s.count(MAX_SEGMENTS, "segment")? {
                    let e = self.elem(s)?;
                    self.elems.push(e);
                }
            }
            10 => {
                let n = s.count(MAX_FUNCTIONS, "functions")?;
                if n != self.funcs.len() - self.imported_funcs {
                    return s.wrong("function and code section have inconsistent lengths");
                }
                for _ in 0..n {
                    let size = s.count(MAX_BODY, "body size")?;
                    let from = s.at();
                    s.take(size)?;
                    self.code.push(from..from + size);
                }
            }
            11 => {
                for _ in 0..s.count(100_000, "data segments")? {
                    let mode = match s.u32()? {
                        1 => Mode::Passive,
                        k @ (0 | 2) => {
                            let m = if k == 2 { s.u32()? } else { 0 };
                            let Some(l) = self.memories.get(m as usize).copied() else {
                                return s.wrong(format!("unknown memory {m}"));
                            };
                            Mode::Active(m, self.start_value(s, l.index())?)
                        }
                        _ => return s.wrong("malformed data segment kind"),
                    };
                    let n = s.u32()? as usize;
                    let from = s.at();
                    s.take(n)?;
                    self.datas.push(Data { mode, bytes: from..from + n });
                }
            }
            12 => *counted = Some(s.count(100_000, "data segments")?),
            _ => {
                for _ in 0..s.count(1_000_000, "tag")? {
                    self.tag(s)?;
                }
            }
        }
        Ok(())
    }

    fn type_index(&self, s: &mut Reader) -> Checked<u32> {
        let t = s.u32()?;
        if t as usize >= self.types.len() { s.wrong(format!("unknown type {t}")) } else { Ok(t) }
    }

    fn tag(&mut self, s: &mut Reader) -> Checked<u32> {
        if s.byte()? != 0 {
            return s.wrong("malformed tag attribute");
        }
        let t = self.type_index(s)?;
        if !self.types[t as usize].results.is_empty() {
            return s.wrong("non-empty tag result type");
        }
        self.tags.push(t);
        self.throws = true;
        Ok(t)
    }

    /// A value that is known before anything runs.
    fn start_value(&mut self, s: &mut Reader, want: ValType) -> Checked<Start> {
        let mut out = Vec::new();
        let mut stack: Vec<ValType> = Vec::new();
        loop {
            let (step, of) = match next(s)? {
                Op::I32Const(v) => (Step::I32(v), ValType::I32),
                Op::I64Const(v) => (Step::I64(v), ValType::I64),
                Op::F32Const(v) => (Step::F32(v), ValType::F32),
                Op::F64Const(v) => (Step::F64(v), ValType::F64),
                Op::V128Const(v) => (Step::V128(v), ValType::V128),
                Op::RefNull(t) => (Step::Null, t),
                Op::RefFunc(f) => {
                    if f as usize >= self.funcs.len() {
                        return s.wrong(format!("unknown function {f}"));
                    }
                    self.declared.insert(f);
                    (Step::Func(f), ValType::Func)
                }
                Op::GlobalGet(g) => match self.globals.get(g as usize) {
                    Some((t, _)) if !t.mutable => (Step::Global(g), t.of),
                    Some(_) => return s.wrong("mutable globals cannot be used in constant expressions"),
                    None => return s.wrong(format!("unknown global {g}")),
                },
                Op::Plain(c @ (0x6A..=0x6C | 0x7C..=0x7E)) => {
                    let t = if c < 0x70 { ValType::I32 } else { ValType::I64 };
                    if stack.pop() != Some(t) || stack.pop() != Some(t) {
                        return s.wrong("type error in constant expression");
                    }
                    (Step::Plain(c), t)
                }
                Op::End => break,
                _ => return s.wrong("opcode is not allowed in constant expressions"),
            };
            stack.push(of);
            out.push(step);
        }
        if stack != [want] {
            return s.wrong(format!("type error in constant expression, expected {}", want.name()));
        }
        Ok(out.into())
    }

    fn elem(&mut self, s: &mut Reader) -> Checked<Elem> {
        let kind = s.u32()?;
        if kind > 7 {
            return s.wrong("malformed elements segment kind");
        }
        let mut place = None;
        if kind & 1 == 0 {
            let t = if kind & 2 != 0 { s.u32()? } else { 0 };
            let Some((of, _)) = self.tables.get(t as usize) else { return s.wrong(format!("unknown table {t}")) };
            let of = *of;
            place = Some((t, of.of, self.start_value(s, of.limits.index())?));
        }
        let (values, named) = (kind & 4 != 0, kind & 3 != 0);
        let mut of = ValType::Func;
        if named && values {
            of = s.ref_type()?;
        } else if named && s.byte()? != 0 {
            return s.wrong("malformed element kind");
        }
        let mode = match place {
            Some((t, want, at)) if want == of => Mode::Active(t, at),
            Some(_) => return s.wrong("type mismatch between table and element segment"),
            None if kind & 2 != 0 => Mode::Declared,
            None => Mode::Passive,
        };
        let mut items = Vec::new();
        for _ in 0..s.count(MAX_SEGMENTS, "elements")? {
            items.push(if values {
                self.start_value(s, of)?
            } else {
                let f = s.u32()?;
                if f as usize >= self.funcs.len() {
                    return s.wrong(format!("unknown function {f}"));
                }
                self.declared.insert(f);
                [Step::Func(f)].into()
            });
        }
        Ok(Elem { mode, of, items })
    }
}
