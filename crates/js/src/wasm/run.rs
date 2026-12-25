//! What a module needs to run: its memory, tables and variables, and all that
//! machine code asks Rust to do.
//!
//! Machine code knows these things by their addresses, so they are never
//! moved. Who keeps them alive is the collector: whatever a table or a
//! variable names belongs to an object that is marked with it.

use super::guard::{self, Bytes, Code};
use super::read::{Item, Mode, Module, Start, Step};
use super::types::{FuncType, GlobalType, Limits, MAX_PAGES, MAX_TABLE, PAGE, ValType};
use super::{build, stubs};
use crate::bigint::BigInt;
use crate::heap::Marker;
use crate::object::{Kind, Res};
use crate::realm::Proto;
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why machine code gave up.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trap {
    Unreachable = 1,
    Memory,
    Zero,
    Remainder,
    /// Division or conversion with a result that is too large.
    Unrepresentable,
    Table,
    /// `call_indirect` beyond the end of a table.
    Undefined,
    Uninitialized,
    Signature,
    Null,
    Stack,
    /// Somebody wants the page to end.
    Stopped,
    /// Nobody caught an exception.
    Exception,
    /// There is no machine code for the function.
    Broken,
    /// The place in the code says why.
    Look,
}

impl Trap {
    const ALL: [Trap; 15] = [
        Trap::Unreachable,
        Trap::Memory,
        Trap::Zero,
        Trap::Remainder,
        Trap::Unrepresentable,
        Trap::Table,
        Trap::Undefined,
        Trap::Uninitialized,
        Trap::Signature,
        Trap::Null,
        Trap::Stack,
        Trap::Stopped,
        Trap::Exception,
        Trap::Broken,
        Trap::Look,
    ];

    pub fn from_code(n: u8) -> Option<Trap> {
        Trap::ALL.get(usize::from(n).checked_sub(1)?).copied()
    }

    fn text(self) -> &'static str {
        match self {
            Trap::Unreachable => "unreachable",
            Trap::Memory => "memory access out of bounds",
            Trap::Zero => "divide by zero",
            Trap::Remainder => "remainder by zero",
            Trap::Unrepresentable => "float or quotient unrepresentable in integer range",
            Trap::Table | Trap::Undefined => "table index is out of bounds",
            Trap::Uninitialized | Trap::Signature => "null function or function signature mismatch",
            Trap::Null => "dereferencing a null pointer",
            Trap::Stack => "Maximum call stack size exceeded",
            Trap::Stopped => "Script was stopped",
            Trap::Exception => "wasm exception",
            Trap::Broken | Trap::Look => "function too large to translate",
        }
    }
}

/// Where machine code finds things. The tests at the end compare this with
/// the structures.
pub mod at {
    pub const STACK_LIMIT: usize = 16;
    pub const PENDING: usize = 24;
    pub const STOP: usize = 32;

    pub const STORE: usize = 0;
    pub const IMPORTS: usize = 8;
    pub const MEMORIES: usize = 16;
    pub const TABLES: usize = 24;
    pub const GLOBALS: usize = 32;
    pub const FIRST_MEMORY: usize = 40;
    pub const FUNCS: usize = 64;

    pub const BASE: usize = 0;
    pub const LENGTH: usize = 8;

    pub const CODE: usize = 0;
    pub const CONTEXT: usize = 8;
    pub const TYPE: usize = 16;
    /// Bytes for each function.
    pub const FUNC: usize = 32;
}

/// One for each page. The first two are also known to `stubs.rs`.
#[repr(C)]
pub struct Store {
    pub exit: usize,
    pub trap: u32,
    pub stack_limit: usize,
    /// The number of the exception that is on its way, or 0.
    pub pending: u64,
    pub stop: *const AtomicBool,
    pub vm: *mut Vm,
    /// Where the processor found something wrong.
    pub place: usize,
}

/// What the machine code of an instance gets as its first argument. All its
/// own functions lie behind it.
#[repr(C)]
pub struct Ctx {
    store: *mut Store,
    imports: *const *const FuncRef,
    memories: *const *mut Span,
    tables: *const *mut Span,
    globals: *const *mut Slot,
    first_memory: *mut Span,
    instance: *const Instance,
    unused: usize,
}

/// Bytes of a memory, or elements of a table.
#[repr(C)]
pub struct Span {
    base: *mut u8,
    length: usize,
}

#[repr(C)]
pub struct FuncRef {
    code: Cell<*const u8>,
    ctx: *mut Ctx,
    of: u32,
    index: u32,
    /// The object that keeps this alive.
    owner: Obj,
    /// The function that scripts see, once somebody asked for it.
    seen: Seen,
}

/// The number of an object, in four bytes.
struct Seen(Cell<u32>);

impl Seen {
    const fn none() -> Seen {
        Seen(Cell::new(u32::MAX))
    }

    fn get(&self) -> Option<Obj> {
        Some(Obj(self.0.get())).filter(|o| o.0 != u32::MAX)
    }
}

const _: () = {
    assert!(size_of::<Ctx>() == at::FUNCS && size_of::<FuncRef>() == at::FUNC);
    assert!(size_of::<Slot>() == build::SLOT as usize);
};

/// A value of any type, as machine code stores it.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Slot(pub [u64; 2]);

impl Slot {
    fn of(v: u64) -> Slot {
        Slot([v, 0])
    }
}

/// Values of scripts that machine code holds, by number. 0 is `null`.
#[derive(Default)]
pub struct Refs {
    all: RefCell<Vec<Value>>,
    free: RefCell<Vec<u32>>,
    /// Those that the last search found in a table or a variable.
    found: RefCell<Vec<bool>>,
}

impl Refs {
    fn put(&self, v: &Value) -> u64 {
        if matches!(v, Value::Null) {
            return 0;
        }
        let mut all = self.all.borrow_mut();
        let i = match self.free.borrow_mut().pop() {
            Some(i) => {
                all[i as usize] = v.clone();
                i as usize
            }
            None => {
                all.push(v.clone());
                all.len() - 1
            }
        };
        i as u64 + 1
    }

    fn get(&self, n: u64) -> Value {
        let Some(i) = n.checked_sub(1) else { return Value::Null };
        self.all.borrow().get(i as usize).cloned().unwrap_or_default()
    }

    fn mark(&self, n: u64, m: &mut Marker) {
        if n == 0 {
            return;
        }
        let i = n as usize - 1;
        if let Some(v) = self.all.borrow().get(i) {
            m.value(v);
        }
        let mut found = self.found.borrow_mut();
        if found.len() <= i {
            found.resize(i + 1, false);
        }
        found[i] = true;
    }

    /// Forgets what nobody named since [`Refs::begin`].
    fn sweep(&self) {
        let (mut all, mut free, found) = (self.all.borrow_mut(), self.free.borrow_mut(), self.found.borrow());
        free.clear();
        for (i, v) in all.iter_mut().enumerate() {
            if !found.get(i).copied().unwrap_or(false) {
                *v = Value::Undefined;
                free.push(i as u32);
            }
        }
    }
}

/// An exception on its way, or in the hands of a module.
struct Thrown {
    tag: Rc<Tag>,
    values: Box<[Slot]>,
    /// The object that scripts see.
    object: Option<Obj>,
}

/// Everything a page has for its modules.
pub struct State {
    store: Box<Store>,
    refs: Rc<Refs>,
    thrown: Vec<Option<Thrown>>,
    /// Modules running inside of each other right now.
    active: usize,
    tables: Vec<Weak<Table>>,
    globals: Vec<Weak<Global>>,
    /// The tag of everything that scripts throw.
    script_tag: Rc<Tag>,
}

impl State {
    /// Collecting may free what machine code still has while it is running.
    pub fn trace(&self, m: &mut Marker) {
        if m.only_new {
            // Machine code tells nobody about its changes.
            self.tables.iter().filter_map(Weak::upgrade).for_each(|t| t.trace(m));
            self.globals.iter().filter_map(Weak::upgrade).for_each(|g| g.trace(m));
        }
        if self.active > 0 || m.only_new {
            m.values(self.refs.all.borrow().iter());
        }
        for t in self.thrown.iter().flatten() {
            t.trace(&self.refs, m);
        }
        if let Some(o) = self.script_tag.object.get() {
            m.object(o);
        }
    }

    /// Before everything is searched from the start.
    pub fn begin(&mut self) {
        self.refs.found.borrow_mut().clear();
        self.tables.retain(|t| t.strong_count() > 0);
        self.globals.retain(|t| t.strong_count() > 0);
        if self.active == 0 {
            self.thrown.clear();
        }
    }

    pub fn end(&mut self) {
        if self.active == 0 {
            self.refs.sweep();
        }
    }
}

impl Thrown {
    fn trace(&self, refs: &Refs, m: &mut Marker) {
        self.object.iter().for_each(|o| m.object(*o));
        for (t, v) in self.tag.of.params.iter().zip(&self.values) {
            trace_slot(*t, v.0[0], refs, m);
        }
    }
}

fn trace_slot(t: ValType, v: u64, refs: &Refs, m: &mut Marker) {
    match t {
        ValType::Func if v != 0 => {
            // SAFETY: whoever holds a function has kept its owner until now.
            m.object(unsafe { (*(v as *const FuncRef)).owner });
        }
        ValType::Extern => refs.mark(v, m),
        _ => {}
    }
}

pub struct Memory {
    span: Box<UnsafeCell<Span>>,
    /// The `ArrayBuffer` that has the bytes.
    buffer: Cell<Obj>,
    pub limits: Limits,
    object: Cell<Option<Obj>>,
}

pub struct Table {
    span: Box<UnsafeCell<Span>>,
    cells: RefCell<Vec<u64>>,
    pub of: ValType,
    pub limits: Limits,
    refs: Rc<Refs>,
}

pub struct Global {
    slot: Box<UnsafeCell<Slot>>,
    pub of: GlobalType,
    refs: Rc<Refs>,
}

pub struct Tag {
    pub of: FuncType,
    object: Cell<Option<Obj>>,
}

/// A function of a script that a module may call.
#[repr(C)]
pub struct Host {
    store: *mut Store,
    f: Value,
    of: &'static FuncType,
    realm: u32,
}

pub struct Instance {
    /// A `Ctx` and all own functions behind it.
    space: Box<[Slot]>,
    pub module: Arc<Module>,
    imports: Box<[*const FuncRef]>,
    memories: Vec<Rc<Memory>>,
    tables: Vec<Rc<Table>>,
    tags: Vec<Rc<Tag>>,
    memory_list: Box<[*mut Span]>,
    table_list: Box<[*mut Span]>,
    global_list: Box<[*mut Slot]>,
    /// All objects of the above, in the order of the indexes.
    objects: Objects,
    /// What is left of the segments.
    datas: RefCell<Vec<bool>>,
    elems: RefCell<Vec<Vec<u64>>>,
    refs: Rc<Refs>,
}

#[derive(Default)]
pub struct Objects {
    pub funcs: Vec<Obj>,
    pub memories: Vec<Obj>,
    pub tables: Vec<Obj>,
    pub globals: Vec<Obj>,
    pub tags: Vec<Obj>,
}

/// What an object with `Kind::Wasm` is.
pub enum Thing {
    Module(Arc<Module>),
    Instance(Box<Instance>),
    Memory(Rc<Memory>),
    Table(Rc<Table>),
    Global(Rc<Global>),
    Tag(Rc<Tag>),
    Exception(Box<Exception>),
    Host(Box<(Host, FuncRef)>),
}

pub struct Exception {
    pub tag: Rc<Tag>,
    pub values: Box<[Slot]>,
    refs: Rc<Refs>,
}

impl Thing {
    pub fn trace(&self, m: &mut Marker) {
        match self {
            Thing::Instance(i) => i.trace(m),
            Thing::Memory(x) => m.object(x.buffer.get()),
            Thing::Table(t) => t.trace(m),
            Thing::Global(g) => g.trace(m),
            Thing::Exception(x) => {
                x.tag.object.get().iter().for_each(|o| m.object(*o));
                for (t, v) in x.tag.of.params.iter().zip(&x.values) {
                    trace_slot(*t, v.0[0], &x.refs, m);
                }
            }
            Thing::Host(x) => {
                m.value(&x.0.f);
                x.1.seen.get().iter().for_each(|o| m.object(*o));
            }
            Thing::Module(_) | Thing::Tag(_) => {}
        }
    }

    pub fn size(&self) -> usize {
        match self {
            Thing::Module(m) => 1000 + m.bytes.len() / 8,
            Thing::Instance(i) => 1000 + i.space.len() * 16,
            Thing::Table(t) => t.cells.borrow().len() * 8,
            _ => 100,
        }
    }
}

impl Instance {
    fn ctx(&self) -> *mut Ctx {
        self.space.as_ptr().cast_mut().cast()
    }

    fn func(&self, i: usize) -> *const FuncRef {
        let imported = self.module.imported_funcs;
        if i < imported {
            return self.imports[i];
        }
        // SAFETY: there is one for each function of the module.
        unsafe { self.ctx().cast::<u8>().add(at::FUNCS + (i - imported) * at::FUNC).cast() }
    }

    fn trace(&self, m: &mut Marker) {
        let o = &self.objects;
        [&o.funcs, &o.memories, &o.tables, &o.globals, &o.tags].into_iter().flatten().for_each(|o| m.object(*o));
        for i in 0..self.module.code.len() {
            // SAFETY: as in `func`.
            unsafe { (*self.func(self.module.imported_funcs + i)).seen.get() }.iter().for_each(|o| m.object(*o));
        }
        for (e, list) in self.module.elems.iter().zip(&*self.elems.borrow()) {
            if e.of == ValType::Extern {
                list.iter().for_each(|v| trace_slot(e.of, *v, &self.refs, m));
            }
        }
    }
}

impl Table {
    fn trace(&self, m: &mut Marker) {
        if self.of != ValType::Exn {
            let mut last = 0;
            for v in &*self.cells.borrow() {
                // Neighbours are often the same.
                if *v != last {
                    trace_slot(self.of, *v, &self.refs, m);
                    last = *v;
                }
            }
        }
    }

    fn settle(&self) {
        let mut cells = self.cells.borrow_mut();
        // SAFETY: nobody else looks at it at the moment.
        unsafe { *self.span.get() = Span { base: cells.as_mut_ptr().cast(), length: cells.len() } };
    }

    pub fn length(&self) -> usize {
        self.cells.borrow().len()
    }

    /// Returns the length before.
    fn grow(&self, by: u64, v: u64) -> Option<u64> {
        let old = self.length() as u64;
        let new = old.checked_add(by).filter(|n| *n <= self.limits.max.unwrap_or(MAX_TABLE).min(MAX_TABLE))?;
        self.cells.borrow_mut().resize(new as usize, v);
        self.settle();
        Some(old)
    }

    fn span(&self) -> *mut Span {
        self.span.get()
    }
}

impl Global {
    fn trace(&self, m: &mut Marker) {
        // SAFETY: only machine code of this thread changes it.
        trace_slot(self.of.of, unsafe { (*self.slot.get()).0[0] }, &self.refs, m);
    }
}

// ---- Machine code ----

/// The machine code of a module, as far as there is some. All threads of the
/// process share it.
#[derive(Default)]
pub struct Made {
    ready: Box<[AtomicPtr<u8>]>,
    /// See [`Asked`].
    asked: Box<[AtomicU8]>,
    /// Finished, but not in its place yet.
    done: Mutex<Vec<(u32, Vec<u8>)>>,
    /// Tells that something has been finished.
    news: Condvar,
    codes: Mutex<Vec<Code>>,
    /// Where the functions begin that are in their place.
    places: Mutex<Vec<(usize, u32)>>,
    beginnings: OnceLock<Option<Code>>,
    /// The ways into functions, by type.
    ways: Box<[AtomicPtr<u8>]>,
}

/// How far a function is.
mod asked {
    pub const NOT: u8 = 0;
    /// Somebody may do it later.
    pub const WAITS: u8 = 1;
    /// Somebody is doing it right now, or has done it.
    pub const BEGUN: u8 = 2;
}

impl Made {
    pub fn prepare(&mut self, n: usize, types: usize) {
        self.ways = (0..types).map(|_| AtomicPtr::default()).collect();
        self.ready = (0..n).map(|_| AtomicPtr::default()).collect();
        self.asked = (0..n).map(|_| AtomicU8::default()).collect();
    }

    /// Bytes of machine code.
    pub fn size(&self) -> usize {
        lock(&self.codes).iter().map(Code::size).sum()
    }
}

impl Module {
    /// Where the functions begin: their code, or something that makes it.
    fn beginning(&self, i: usize) -> Option<*const u8> {
        let ready = self.made.ready[i].load(Ordering::Acquire);
        if !ready.is_null() {
            return Some(ready);
        }
        let all = self.made.beginnings.get_or_init(|| {
            let own = &self.funcs[self.imported_funcs..];
            Code::new(&stubs::beginnings(own.iter().map(|t| build::needs_place(&self.types[*t as usize]))))
        });
        // SAFETY: there is a beginning for each function.
        all.as_ref().map(|c| unsafe { c.start().add(stubs::HEAD + i * stubs::EACH) })
    }

    /// The machine code of a function, made now if need be.
    fn code(self: &Arc<Module>, i: usize) -> *const u8 {
        let made = &self.made;
        let have = || made.ready[i].load(Ordering::Acquire);
        if !have().is_null() {
            return have();
        }
        let own = made.asked[i].swap(asked::BEGUN, Ordering::AcqRel) != asked::BEGUN;
        let mut batch = Vec::new();
        if own {
            let text = self.translate(i, 0);
            batch.push((i as u32, text));
        }
        let mut done = lock(&made.done);
        batch.append(&mut done);
        // Whoever has begun is nearly always further than we would be.
        while !batch.iter().any(|b| b.0 as usize == i) {
            if !have().is_null() {
                break;
            }
            let (d, late) = made
                .news
                .wait_timeout(done, std::time::Duration::from_secs(10))
                .unwrap_or_else(PoisonError::into_inner);
            done = d;
            batch.append(&mut done);
            if late.timed_out() && !batch.iter().any(|b| b.0 as usize == i) {
                batch.push((i as u32, build::function(self, i).map_or_else(Vec::new, |f| f.0)));
            }
        }
        drop(done);
        self.put(batch);
        have()
    }

    /// `far` says how many calls away from one that is needed it is.
    fn translate(self: &Arc<Module>, i: usize, far: u8) -> Vec<u8> {
        let Some((text, calls)) = build::function(self, i) else {
            return build::broken(self, i).expect("a very small function");
        };
        if far < FAR {
            // The first one is called first, so it has to come out first.
            for c in calls.into_iter().rev() {
                let a = &self.made.asked[c as usize];
                if a.compare_exchange(asked::NOT, asked::WAITS, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
                    order(Job { module: Arc::downgrade(self), function: c, far: far + 1 });
                }
            }
        }
        text
    }

    /// Makes finished code executable. Many functions share a page.
    fn put(self: &Arc<Module>, batch: Vec<(u32, Vec<u8>)>) {
        let mut all = Vec::with_capacity(batch.iter().map(|b| b.1.len() + 16).sum());
        let mut places = Vec::with_capacity(batch.len());
        for (i, text) in batch {
            all.resize(all.len().next_multiple_of(16), 0);
            places.push((i, all.len()));
            all.extend(text);
        }
        let Some(code) = Code::new(&all) else { return };
        for (i, at) in places.iter().copied() {
            // SAFETY: inside of what was just written.
            let start = unsafe { code.start().add(at) };
            self.made.ready[i as usize].store(start.cast_mut(), Ordering::Release);
        }
        let start = code.start() as usize;
        lock(&self.made.places).extend(places.iter().map(|(i, at)| (start + at, *i)));
        lock(&PIECES).insert(start, (code.size(), Arc::downgrade(self)));
        lock(&self.made.codes).push(code);
    }
}

/// Whose code is where, for when something goes wrong in it.
static PIECES: Mutex<BTreeMap<usize, (usize, std::sync::Weak<Module>)>> = Mutex::new(BTreeMap::new());

impl Drop for Made {
    fn drop(&mut self) {
        let mut pieces = lock(&PIECES);
        for c in &*lock(&self.codes) {
            pieces.remove(&(c.start() as usize));
        }
    }
}

fn reason(place: usize) -> Option<Trap> {
    let (start, (size, m)) = lock(&PIECES).range(..=place).next_back().map(|(s, p)| (*s, p.clone()))?;
    let m = m.upgrade().filter(|_| place < start + size)?;
    let (at, i) = lock(&m.made.places).iter().filter(|p| p.0 <= place).max().copied()?;
    build::reason(&m, i as usize, place - at)
}

struct Job {
    module: std::sync::Weak<Module>,
    function: u32,
    far: u8,
}

/// Calls of calls are looked at up to here.
const FAR: u8 = 3;

/// What will probably be called next. The newest is the most likely.
static JOBS: (Mutex<Vec<Job>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

fn order(job: Job) {
    static HANDS: OnceLock<usize> = OnceLock::new();
    let n = *HANDS.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(1, usize::from).saturating_sub(1).min(3);
        let hire = |_: &usize| std::thread::Builder::new().name("wasm".into()).stack_size(8 << 20).spawn(help).is_ok();
        (0..n).take_while(hire).count()
    });
    if n > 0 {
        lock(&JOBS.0).push(job);
        JOBS.1.notify_one();
    }
}

fn help() {
    loop {
        let job = {
            let mut all = lock(&JOBS.0);
            loop {
                if let Some(j) = all.pop() {
                    break j;
                }
                all = JOBS.1.wait(all).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let (Some(m), i) = (job.module.upgrade(), job.function as usize) else { continue };
        let a = &m.made.asked[i];
        if a.compare_exchange(asked::WAITS, asked::BEGUN, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            let text = m.translate(i, job.far);
            lock(&m.made.done).push((job.function, text));
            m.made.news.notify_all();
        }
    }
}

/// The ways into and out of functions of a type, for the whole process.
#[derive(Clone, Copy, Default)]
struct Ways {
    inside: usize,
    outside: usize,
}

fn way(t: &FuncType, inside: bool) -> *const u8 {
    type All = (HashMap<u32, Ways>, Vec<Code>);
    static ALL: LazyLock<Mutex<All>> = LazyLock::new(Mutex::default);
    let mut all = lock(&ALL);
    let n = t.number();
    let have = all.0.get(&n).copied().unwrap_or_default();
    let have = if inside { have.inside } else { have.outside };
    if have != 0 {
        return have as *const u8;
    }
    let text = if inside { build::way_in(t) } else { build::way_out(t) };
    let Some(code) = text.and_then(|t| Code::new(&t)) else { return std::ptr::null() };
    let start = code.start();
    all.1.push(code);
    let w = all.0.entry(n).or_default();
    *(if inside { &mut w.inside } else { &mut w.outside }) = start as usize;
    start
}

/// The type with this number. There are few of them, and they stay.
fn type_of(number: u32, like: &FuncType) -> &'static FuncType {
    static ALL: LazyLock<Mutex<HashMap<u32, &'static FuncType>>> = LazyLock::new(Mutex::default);
    lock(&ALL).entry(number).or_insert_with(|| Box::leak(Box::new(like.clone())))
}

macro_rules! helpers {
    ($($(#[$m:meta])* pub fn $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)? $body:block)*) => {
        $(
            $(#[$m])*
            ///
            /// # Safety
            /// Only the machine code of a living instance may call it.
            #[cfg(target_arch = "x86_64")]
            pub unsafe extern "sysv64" fn $name($($a: $t),*) $(-> $r)? $body
            $(#[$m])*
            ///
            /// # Safety
            /// As above.
            #[cfg(not(target_arch = "x86_64"))]
            pub unsafe extern "C" fn $name($($a: $t),*) $(-> $r)? $body
        )*
    };
}

fn instance<'a>(ctx: *mut Ctx) -> &'a Instance {
    // SAFETY: machine code only runs while its instance is alive.
    unsafe { &*(*ctx).instance }
}

fn vm_of<'a>(ctx: *mut Ctx) -> &'a mut Vm {
    // SAFETY: the page waits for the machine code that calls this.
    unsafe { &mut *(*(*ctx).store).vm }
}

/// The part of a list that is meant, if all of it is there.
fn part(from: u64, n: u64, length: usize) -> Option<std::ops::Range<usize>> {
    let end = from.checked_add(n).filter(|e| *e <= length as u64)?;
    Some(from as usize..end as usize)
}

impl Memory {
    /// SAFETY: nobody may change its length meanwhile.
    #[allow(clippy::mut_from_ref)]
    unsafe fn bytes(&self) -> &mut [u8] {
        // SAFETY: the span is always up to date.
        unsafe {
            let s = &*self.span.get();
            std::slice::from_raw_parts_mut(s.base, s.length)
        }
    }

    fn settle(&self, bytes: &mut Bytes) {
        // SAFETY: nobody else looks at it at the moment.
        unsafe { *self.span.get() = Span { base: bytes.as_mut_ptr(), length: bytes.len() } };
    }

    pub fn pages(&self) -> u64 {
        // SAFETY: as above.
        unsafe { ((*self.span.get()).length / PAGE) as u64 }
    }
}

helpers! {
    /// Makes the code of a function that is called for the first time.
    pub fn lazy(ctx: *mut Ctx, i: u32) -> *const u8 {
        let x = instance(ctx);
        let code = x.module.code(i as usize);
        // SAFETY: a function of this instance.
        unsafe { (*x.func(x.module.imported_funcs + i as usize)).code.set(code) };
        code
    }

    pub fn call_script(ctx: *mut Ctx, values: *mut Slot) {
        // SAFETY: for functions of scripts the context is a `Host`.
        let h = unsafe { &*ctx.cast::<Host>() };
        // SAFETY: as in `vm_of`.
        let vm = unsafe { &mut *(*h.store).vm };
        let n = h.of.params.len().max(h.of.results.len());
        // SAFETY: `way_out` has made room for so many.
        let values = unsafe { std::slice::from_raw_parts_mut(values, n) };
        let r = vm.in_realm(h.realm, |vm| run_script(vm, h, values));
        if let Err(e) = r {
            vm.throw_into(e);
        }
    }

    pub fn memory_grow(ctx: *mut Ctx, n: u64, by: u64) -> u64 {
        let x = instance(ctx);
        let o = x.objects.memories[n as usize];
        vm_of(ctx).grow_memory(o, &x.memories[n as usize], by).unwrap_or(u64::MAX)
    }

    pub fn memory_init(ctx: *mut Ctx, to: u64, from: u64, n: u64, data: u64, memory: u64) -> u64 {
        let x = instance(ctx);
        let gone = x.datas.borrow()[data as usize];
        let all = &x.module.bytes[if gone { 0..0 } else { x.module.datas[data as usize].bytes.clone() }];
        // SAFETY: nothing else runs until this returns.
        let bytes = unsafe { x.memories[memory as usize].bytes() };
        let (Some(a), Some(b)) = (part(to, n, bytes.len()), part(from, n, all.len())) else { return 0 };
        bytes[a].copy_from_slice(&all[b]);
        1
    }

    pub fn data_drop(ctx: *mut Ctx, data: u64) {
        instance(ctx).datas.borrow_mut()[data as usize] = true;
    }

    pub fn memory_copy(ctx: *mut Ctx, to: u64, from: u64, n: u64, a: u64, b: u64) -> u64 {
        let x = instance(ctx);
        let (a, b) = (x.memories[a as usize].span.get(), x.memories[b as usize].span.get());
        // SAFETY: both parts are there; they may overlap.
        unsafe {
            let (Some(t), Some(f)) = (part(to, n, (*a).length), part(from, n, (*b).length)) else { return 0 };
            std::ptr::copy((*b).base.add(f.start), (*a).base.add(t.start), t.len());
        }
        1
    }

    pub fn memory_fill(ctx: *mut Ctx, to: u64, v: u64, n: u64, memory: u64, _unused: u64) -> u64 {
        // SAFETY: nothing else runs until this returns.
        let bytes = unsafe { instance(ctx).memories[memory as usize].bytes() };
        let Some(r) = part(to, n, bytes.len()) else { return 0 };
        bytes[r].fill(v as u8);
        1
    }

    pub fn table_init(ctx: *mut Ctx, to: u64, from: u64, n: u64, elem: u64, table: u64) -> u64 {
        let x = instance(ctx);
        let (list, mut cells) = (x.elems.borrow(), x.tables[table as usize].cells.borrow_mut());
        let list = &list[elem as usize];
        let (Some(a), Some(b)) = (part(to, n, cells.len()), part(from, n, list.len())) else { return 0 };
        cells[a].copy_from_slice(&list[b]);
        1
    }

    pub fn elem_drop(ctx: *mut Ctx, elem: u64) {
        instance(ctx).elems.borrow_mut()[elem as usize] = Vec::new();
    }

    pub fn table_copy(ctx: *mut Ctx, to: u64, from: u64, n: u64, a: u64, b: u64) -> u64 {
        let x = instance(ctx);
        let list = {
            let from_list = x.tables[b as usize].cells.borrow();
            let Some(r) = part(from, n, from_list.len()) else { return 0 };
            from_list[r].to_vec()
        };
        let mut cells = x.tables[a as usize].cells.borrow_mut();
        let Some(r) = part(to, n, cells.len()) else { return 0 };
        cells[r].copy_from_slice(&list);
        1
    }

    pub fn table_fill(ctx: *mut Ctx, to: u64, v: u64, n: u64, table: u64, _unused: u64) -> u64 {
        let mut cells = instance(ctx).tables[table as usize].cells.borrow_mut();
        let Some(r) = part(to, n, cells.len()) else { return 0 };
        cells[r].fill(v);
        1
    }

    pub fn table_grow(ctx: *mut Ctx, table: u64, v: u64, by: u64) -> u64 {
        instance(ctx).tables[table as usize].grow(by, v).unwrap_or(u64::MAX)
    }

    /// Begins an exception.
    pub fn throw(ctx: *mut Ctx, tag: u64, values: *const Slot) {
        let tag = instance(ctx).tags[tag as usize].clone();
        // SAFETY: there are as many as the tag has.
        let values = unsafe { std::slice::from_raw_parts(values, tag.of.params.len()) }.into();
        vm_of(ctx).begin_throw(Thrown { tag, values, object: None });
    }

    pub fn is_tag(ctx: *mut Ctx, tag: u64) -> u64 {
        let vm = vm_of(ctx);
        // SAFETY: as in `vm_of`.
        let n = unsafe { (*(*ctx).store).pending };
        let own = &instance(ctx).tags[tag as usize];
        vm.thrown(n).is_some_and(|t| Rc::ptr_eq(&t.tag, own)).into()
    }

    /// Takes the exception that is on its way, and gives `n` values of it.
    pub fn catch(ctx: *mut Ctx, values: *mut Slot, count: u64) -> u64 {
        let vm = vm_of(ctx);
        // SAFETY: as in `vm_of`.
        let n = std::mem::take(unsafe { &mut (*(*ctx).store).pending });
        if let Some(t) = vm.thrown(n) {
            // SAFETY: there is room for so many.
            unsafe { std::ptr::copy_nonoverlapping(t.values.as_ptr(), values, t.values.len().min(count as usize)) };
        }
        n
    }
}

fn run_script(vm: &mut Vm, h: &Host, values: &mut [Slot]) -> Res<()> {
    let args: Vec<Value> =
        h.of.params.iter().zip(&*values).map(|(t, v)| vm.slot_value(*t, *v)).collect::<Res<Vec<Value>>>()?;
    let args = vm.scoped(&args, |vm| vm.call(&h.f, Value::Undefined, &args));
    let r = args?;
    match &*h.of.results {
        [] => {}
        [t] => values[0] = vm.value_slot(*t, &r)?,
        all => {
            let list = vm.collect_items(&r)?;
            if list.len() != all.len() {
                return Err(vm.type_error("multi-return length mismatch"));
            }
            for (i, t) in all.iter().enumerate() {
                values[i] = vm.value_slot(*t, &list[i])?;
            }
        }
    }
    Ok(())
}

impl Vm {
    pub(crate) fn wasm(&mut self) -> &mut State {
        let vm: *mut Vm = self;
        static NEVER: AtomicBool = AtomicBool::new(false);
        let stop = self.interrupt.as_ref().map_or(&raw const NEVER, Arc::as_ptr);
        let w = self.wasm.get_or_insert_with(|| {
            let store = Store { exit: 0, trap: 0, stack_limit: 0, pending: 0, stop, vm, place: 0 };
            let of = FuncType { params: [ValType::Extern].into(), results: [].into() };
            Box::new(State {
                store: Box::new(store),
                refs: Rc::default(),
                thrown: Vec::new(),
                active: 0,
                tables: Vec::new(),
                globals: Vec::new(),
                script_tag: Rc::new(Tag { of, object: Cell::new(None) }),
            })
        });
        w.store.vm = vm;
        w
    }

    pub(crate) fn thing(&self, v: &Value) -> Option<&Thing> {
        match self.heap.kind(v.as_obj()?) {
            Kind::Wasm(t) => Some(t),
            _ => None,
        }
    }

    // ---- Values ----

    pub(crate) fn slot_value(&mut self, t: ValType, v: Slot) -> Res {
        let n = v.0[0];
        Ok(match t {
            ValType::I32 => Value::Num(f64::from(n as u32 as i32)),
            ValType::I64 => Value::BigInt(Rc::new(BigInt::from_i64(n as i64))),
            ValType::F32 => Value::Num(f64::from(f32::from_bits(n as u32))),
            ValType::F64 => Value::Num(f64::from_bits(n)),
            ValType::Func if n == 0 => Value::Null,
            ValType::Func => Value::Obj(self.seen_function(n as *const FuncRef)),
            ValType::Extern => self.wasm().refs.get(n),
            ValType::V128 | ValType::Exn => return Err(self.type_error("type incompatibility when transforming to JS")),
        })
    }

    pub(crate) fn value_slot(&mut self, t: ValType, v: &Value) -> Res<Slot> {
        Ok(Slot::of(match t {
            ValType::I32 => match v {
                Value::Num(n) => u64::from(crate::convert::to_int32(*n) as u32),
                v => u64::from(self.to_int32(v)? as u32),
            },
            ValType::I64 => self.to_bigint(v)?.wrap(64, false).low_u64(),
            ValType::F32 => u64::from((self.to_number(v)? as f32).to_bits()),
            ValType::F64 => self.to_number(v)?.to_bits(),
            ValType::Func => match self.as_function(v) {
                Some(f) => f as u64,
                None => return Err(self.type_error("WebAssembly objects are opaque: not a function of a module")),
            },
            ValType::Extern => {
                self.heap.debt += 32;
                self.wasm().refs.put(v)
            }
            ValType::V128 | ValType::Exn => {
                return Err(self.type_error("type incompatibility when transforming from JS"));
            }
        }))
    }

    /// The function of a module behind the one that scripts see; `null` is
    /// one as well.
    fn as_function(&self, v: &Value) -> Option<*const FuncRef> {
        if matches!(v, Value::Null) {
            return Some(std::ptr::null());
        }
        let Kind::Native(f) = self.heap.kind(v.as_obj()?) else { return None };
        if !std::ptr::fn_addr_eq(f.f, call_export as crate::object::Native) {
            return None;
        }
        let [owner, Value::Num(i)] = &f.data[..] else { return None };
        match self.thing(owner)? {
            Thing::Instance(x) => Some(x.func(*i as usize)),
            Thing::Host(x) => Some(&x.1),
            _ => None,
        }
    }

    fn seen_function(&mut self, f: *const FuncRef) -> Obj {
        // SAFETY: whoever has it keeps its owner.
        let r = unsafe { &*f };
        if let Some(o) = r.seen.get() {
            return o;
        }
        let (of, index) = (self.function_type(r), r.index);
        let o = self.native_with(
            &index.to_string(),
            of.params.len() as u32,
            call_export,
            vec![Value::Obj(r.owner), Value::Num(f64::from(index))],
        );
        r.seen.0.set(o.0);
        // It has a new thing now.
        self.heap.kind_mut(r.owner);
        o
    }

    fn function_type(&self, r: &FuncRef) -> &'static FuncType {
        let like = match self.heap.kind(r.owner) {
            Kind::Wasm(Thing::Instance(x)) => x.module.func_type(r.index),
            Kind::Wasm(Thing::Host(x)) => x.0.of,
            _ => unreachable!("only these have functions"),
        };
        type_of(r.of, like)
    }

    /// Calls a function of a module.
    fn call_function(&mut self, f: *const FuncRef, args: &[Value]) -> Res {
        // SAFETY: whoever has it keeps its owner, also while it runs.
        let r = unsafe { &*f };
        let (of, entry) = match self.heap.kind(r.owner) {
            Kind::Wasm(Thing::Instance(x)) => {
                let t = x.module.funcs[r.index as usize] as usize;
                // SAFETY: as above.
                let of: &'static FuncType = unsafe { &*std::ptr::from_ref(&x.module.types[t]) };
                let known = &x.module.made.ways[t];
                let mut entry = known.load(Ordering::Relaxed).cast_const();
                if entry.is_null() {
                    entry = way(of, true);
                    known.store(entry.cast_mut(), Ordering::Relaxed);
                }
                (of, entry)
            }
            _ => {
                let of = self.function_type(r);
                (of, way(of, true))
            }
        };
        if entry.is_null() {
            return Err(self.range_error("Out of memory"));
        }
        let mut few = [Slot::default(); 8];
        let mut many = Vec::new();
        let n = of.params.len().max(of.results.len());
        let slots = if n <= few.len() {
            &mut few[..]
        } else {
            many.resize(n, Slot::default());
            &mut many[..]
        };
        for (i, t) in of.params.iter().enumerate() {
            slots[i] = self.value_slot(*t, args.get(i).unwrap_or(&Value::Undefined))?;
        }
        self.go_into(entry, r, slots)?;
        match &*of.results {
            [] => Ok(Value::Undefined),
            [t] => self.slot_value(*t, slots[0]),
            all => {
                let list =
                    all.iter().zip(&*slots).map(|(t, v)| self.slot_value(*t, *v)).collect::<Res<Vec<Value>>>()?;
                Ok(Value::Obj(self.new_array(list)))
            }
        }
    }

    fn go_into(&mut self, entry: *const u8, r: &FuncRef, slots: &mut [Slot]) -> Res<()> {
        let limit = self.stack_floor();
        let w = self.wasm();
        w.active += 1;
        w.store.stack_limit = limit;
        let store: *mut Store = &raw mut *w.store;
        // SAFETY: everything belongs to a living instance, and the entry was
        // made for this type.
        let (left, why, pending) = unsafe {
            let (before, other) = ((*store).exit, guard::run(store));
            let left = stubs::enter(entry, r.code.get(), r.ctx, slots.as_mut_ptr().cast(), store);
            (*store).exit = before;
            guard::run(other);
            (left != 0, (*store).trap, std::mem::take(&mut (*store).pending))
        };
        let w = self.wasm();
        w.active -= 1;
        if pending != 0 {
            return Err(self.object_of(pending));
        }
        if !left {
            return Ok(());
        }
        let mut t = Trap::from_code(why as u8).unwrap_or(Trap::Broken);
        if t == Trap::Look {
            t = reason(self.wasm().store.place).unwrap_or(t);
        }
        Err(match t {
            Trap::Stack => self.range_error(t.text()),
            Trap::Stopped => {
                self.terminated = true;
                self.range_error(t.text())
            }
            t => self.error(Proto::WasmRuntimeError, t.text()),
        })
    }

    // ---- Exceptions ----

    fn thrown(&mut self, n: u64) -> Option<&Thrown> {
        self.wasm().thrown.get(n.checked_sub(1)? as usize)?.as_ref()
    }

    fn begin_throw(&mut self, t: Thrown) {
        self.heap.debt += 100;
        let w = self.wasm();
        w.thrown.push(Some(t));
        w.store.pending = w.thrown.len() as u64;
    }

    /// Something that a script has thrown goes on through machine code.
    fn throw_into(&mut self, e: Value) {
        let t = match self.thing(&e) {
            Some(Thing::Exception(x)) => Thrown { tag: x.tag.clone(), values: x.values.clone(), object: e.as_obj() },
            _ => {
                let tag = self.wasm().script_tag.clone();
                let v = self.wasm().refs.put(&e);
                Thrown { tag, values: [Slot::of(v)].into(), object: None }
            }
        };
        self.begin_throw(t);
    }

    /// What scripts see of an exception.
    fn object_of(&mut self, n: u64) -> Value {
        let script = self.wasm().script_tag.clone();
        let Some(t) = self.thrown(n) else { return Value::Undefined };
        if let Some(o) = t.object {
            return Value::Obj(o);
        }
        let (tag, values) = (t.tag.clone(), t.values.clone());
        if Rc::ptr_eq(&tag, &script) {
            return self.wasm().refs.get(values[0].0[0]);
        }
        let refs = self.wasm().refs.clone();
        let o = self
            .new_object(Proto::WasmException, Kind::Wasm(Thing::Exception(Box::new(Exception { tag, values, refs }))));
        Value::Obj(o)
    }

    pub(crate) fn script_tag(&mut self) -> Obj {
        let t = self.wasm().script_tag.clone();
        self.tag_object(t)
    }

    fn tag_object(&mut self, t: Rc<Tag>) -> Obj {
        if let Some(o) = t.object.get() {
            return o;
        }
        let o = self.new_object(Proto::WasmTag, Kind::Wasm(Thing::Tag(t.clone())));
        t.object.set(Some(o));
        o
    }

    // ---- Things ----

    pub(crate) fn new_memory(&mut self, limits: Limits, o: Option<Obj>) -> Res<Obj> {
        let new = |n: usize| if limits.wide { zeroed(n, 0).map(Bytes::from) } else { Bytes::guarded(n) };
        let Some(mut bytes) = usize::try_from(limits.min).ok().and_then(|n| new(n.checked_mul(PAGE)?)) else {
            return Err(self.range_error("WebAssembly.Memory(): could not allocate memory"));
        };
        let span = Box::new(UnsafeCell::new(Span { base: bytes.as_mut_ptr(), length: bytes.len() }));
        let buffer = self.fixed_buffer(bytes);
        let m = Rc::new(Memory { span, buffer: Cell::new(buffer), limits, object: Cell::new(None) });
        let kind = Kind::Wasm(Thing::Memory(m.clone()));
        let o = self.place(o, Proto::WasmMemory, kind);
        m.object.set(Some(o));
        Ok(o)
    }

    /// Puts something into an object that is there already, or a new one.
    fn place(&mut self, o: Option<Obj>, p: Proto, kind: Kind) -> Obj {
        match o {
            Some(o) => {
                *self.heap.kind_mut(o) = kind;
                o
            }
            None => self.new_object(p, kind),
        }
    }

    /// An `ArrayBuffer` whose bytes nobody can take away.
    fn fixed_buffer(&mut self, bytes: Bytes) -> Obj {
        // Addresses are not without end either.
        self.heap.debt += bytes.len().clamp(1 << 16, 1 << 20);
        let b = self.new_object(Proto::ArrayBuffer, Kind::Buffer(bytes));
        self.fix_buffer(b);
        b
    }

    pub(crate) fn memory_buffer(&self, m: &Memory) -> Obj {
        m.buffer.get()
    }

    /// Returns the number of pages before, if there was room.
    pub(crate) fn grow_memory(&mut self, o: Obj, m: &Memory, by: u64) -> Option<u64> {
        let old = m.pages();
        let most = m.limits.max.unwrap_or(MAX_PAGES).min(MAX_PAGES);
        let new = old.checked_add(by).filter(|n| *n <= most)?;
        let buffer = m.buffer.get();
        // The old buffer is empty from now on, even if nothing grows.
        let mut bytes = self.release_buffer(buffer);
        let want = new as usize * PAGE;
        let ok = if bytes.is_guarded() {
            bytes.grow(want)
        } else if want > bytes.capacity() {
            // Some more, as it will probably go on.
            let spare = (want / 4).min(16 << 20).min((most - new) as usize * PAGE);
            let new = zeroed(want, spare).or_else(|| zeroed(want, 0)).map(|mut b| {
                b[..bytes.len()].copy_from_slice(&bytes);
                bytes = b.into();
            });
            new.is_some()
        } else {
            bytes.resize(want, 0);
            true
        };
        if !ok {
            let b = self.fixed_buffer(bytes);
            self.settle_memory(o, m, b);
            return None;
        }
        let b = self.fixed_buffer(bytes);
        self.settle_memory(o, m, b);
        Some(old)
    }

    fn settle_memory(&mut self, o: Obj, m: &Memory, buffer: Obj) {
        m.buffer.set(buffer);
        if let Kind::Buffer(b) = self.heap.kind_mut(buffer) {
            m.settle(b);
        }
        // It names another object now.
        self.heap.kind_mut(o);
    }

    pub(crate) fn new_table(&mut self, of: ValType, limits: Limits, first: Slot, o: Option<Obj>) -> Res<Obj> {
        if limits.min > MAX_TABLE {
            return Err(self.range_error("WebAssembly.Table(): could not allocate table"));
        }
        let refs = self.wasm().refs.clone();
        let cells = RefCell::new(vec![first.0[0]; limits.min as usize]);
        let span = Box::new(UnsafeCell::new(Span { base: std::ptr::null_mut(), length: 0 }));
        let t = Rc::new(Table { span, cells, of, limits, refs });
        t.settle();
        self.wasm().tables.push(Rc::downgrade(&t));
        Ok(self.place(o, Proto::WasmTable, Kind::Wasm(Thing::Table(t))))
    }

    pub(crate) fn table_get(&mut self, t: &Table, i: u64) -> Res<Option<Value>> {
        let v = t.cells.borrow().get(i as usize).copied();
        v.map(|v| self.slot_value(t.of, Slot::of(v))).transpose()
    }

    pub(crate) fn table_set(&mut self, t: &Table, i: u64, v: Slot) -> bool {
        t.cells.borrow_mut().get_mut(i as usize).map(|c| *c = v.0[0]).is_some()
    }

    pub(crate) fn table_grow(&mut self, t: &Table, by: u64, v: Slot) -> Option<u64> {
        t.grow(by, v.0[0])
    }

    pub(crate) fn new_global(&mut self, of: GlobalType, v: Slot, o: Option<Obj>) -> Obj {
        let refs = self.wasm().refs.clone();
        let g = Rc::new(Global { slot: Box::new(UnsafeCell::new(v)), of, refs });
        if of.of.is_ref() {
            self.wasm().globals.push(Rc::downgrade(&g));
        }
        self.place(o, Proto::WasmGlobal, Kind::Wasm(Thing::Global(g)))
    }

    pub(crate) fn global_get(&mut self, g: &Global) -> Res {
        // SAFETY: only machine code of this thread changes it.
        let v = unsafe { *g.slot.get() };
        self.slot_value(g.of.of, v)
    }

    pub(crate) fn global_set(&mut self, g: &Global, v: &Value) -> Res<()> {
        let v = self.value_slot(g.of.of, v)?;
        // SAFETY: as above.
        unsafe { *g.slot.get() = v };
        Ok(())
    }

    pub(crate) fn new_tag(&mut self, params: Box<[ValType]>, o: Obj) {
        let t = Rc::new(Tag { of: FuncType { params, results: [].into() }, object: Cell::new(Some(o)) });
        *self.heap.kind_mut(o) = Kind::Wasm(Thing::Tag(t));
    }

    pub(crate) fn new_exception(&mut self, tag: Rc<Tag>, values: Vec<Slot>, o: Obj) {
        let refs = self.wasm().refs.clone();
        *self.heap.kind_mut(o) = Kind::Wasm(Thing::Exception(Box::new(Exception { tag, values: values.into(), refs })));
    }

    /// A function of a script as one that modules can call.
    fn host_function(&mut self, f: &Value, number: u32, of: &FuncType) -> Res<(Obj, *const FuncRef)> {
        let code = way(of, false);
        if code.is_null() {
            return Err(self.range_error("Out of memory"));
        }
        let realm = self.realm();
        let store = &raw mut *self.wasm().store;
        let of = type_of(number, of);
        let o = self.new_object(Proto::Object, Kind::Ordinary);
        let h = Host { store, f: f.clone(), of, realm };
        let (code, seen) = (Cell::new(code), Seen::none());
        let mut x = Box::new((h, FuncRef { code, ctx: std::ptr::null_mut(), of: number, index: 0, owner: o, seen }));
        x.1.ctx = (&raw const x.0).cast_mut().cast();
        let at = &raw const x.1;
        *self.heap.kind_mut(o) = Kind::Wasm(Thing::Host(x));
        Ok((o, at))
    }

    // ---- Instances ----

    fn no_link(&mut self, what: &str, i: usize, m: &Module, why: &str) -> Value {
        let x = &m.imports[i];
        let text = format!("{what}: Import #{i} \"{}\" \"{}\": {why}", x.from, x.name);
        self.error(Proto::WasmLinkError, &text)
    }

    /// Makes an instance of a module. `values` are its imports in order.
    pub(crate) fn instantiate(&mut self, m: &Arc<Module>, values: &[Value], what: &str) -> Res<Obj> {
        let mut objects = Objects::default();
        let (mut imports, mut memories, mut tables, mut globals, mut tags) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (i, (x, v)) in m.imports.iter().zip(values).enumerate() {
            match x.item {
                Item::Func(t) => {
                    if !self.is_callable(v) {
                        return Err(self.no_link(what, i, m, "function import requires a callable"));
                    }
                    let (number, of) = (m.numbers[t as usize], &m.types[t as usize]);
                    if let Some(f) = self.as_function(v) {
                        // SAFETY: the function object keeps it.
                        let r = unsafe { &*f };
                        if r.of != number {
                            return Err(self.no_link(what, i, m, "imported function does not match the expected type"));
                        }
                        objects.funcs.push(r.owner);
                        imports.push(f);
                    } else {
                        let (o, r) = self.host_function(v, number, of)?;
                        objects.funcs.push(o);
                        imports.push(r);
                    }
                }
                Item::Memory(l) => {
                    let Some(Thing::Memory(x)) = self.thing(v) else {
                        return Err(self.no_link(what, i, m, "memory import must be a WebAssembly.Memory object"));
                    };
                    let x = x.clone();
                    if !l.takes(x.pages(), x.limits.max, x.limits.wide) {
                        return Err(self.no_link(what, i, m, "memory import has incompatible size or maximum"));
                    }
                    memories.push(x);
                    objects.memories.extend(v.as_obj());
                }
                Item::Table(t) => {
                    let Some(Thing::Table(x)) = self.thing(v) else {
                        return Err(self.no_link(what, i, m, "table import requires a WebAssembly.Table"));
                    };
                    let x = x.clone();
                    if x.of != t.of || !t.limits.takes(x.length() as u64, x.limits.max, x.limits.wide) {
                        return Err(self.no_link(what, i, m, "table import has incompatible type, size or maximum"));
                    }
                    tables.push(x);
                    objects.tables.extend(v.as_obj());
                }
                Item::Global(t) => {
                    if let Some(Thing::Global(x)) = self.thing(v) {
                        let x = x.clone();
                        if x.of != t {
                            return Err(self.no_link(what, i, m, "imported global does not match the expected type"));
                        }
                        globals.push(x);
                        objects.globals.extend(v.as_obj());
                        continue;
                    }
                    if t.mutable {
                        let why = "imported mutable global must be a WebAssembly.Global object";
                        return Err(self.no_link(what, i, m, why));
                    }
                    let ok = match t.of {
                        ValType::I32 | ValType::F32 | ValType::F64 => matches!(v, Value::Num(_)),
                        ValType::I64 => matches!(v, Value::BigInt(_)),
                        ValType::Func => self.as_function(v).is_some(),
                        ValType::Extern => true,
                        ValType::V128 | ValType::Exn => false,
                    };
                    if !ok {
                        let why = "global import must be a number, valid Wasm reference, or WebAssembly.Global object";
                        return Err(self.no_link(what, i, m, why));
                    }
                    let v = self.value_slot(t.of, v)?;
                    let o = self.new_global(t, v, None);
                    let Kind::Wasm(Thing::Global(x)) = self.heap.kind(o) else { unreachable!("just made") };
                    globals.push(x.clone());
                    objects.globals.push(o);
                }
                Item::Tag(t) => {
                    let Some(Thing::Tag(x)) = self.thing(v) else {
                        return Err(self.no_link(what, i, m, "tag import requires a WebAssembly.Tag"));
                    };
                    if x.of.params != m.types[t as usize].params {
                        return Err(self.no_link(what, i, m, "imported tag does not match the expected type"));
                    }
                    tags.push(x.clone());
                    objects.tags.extend(v.as_obj());
                }
            }
        }
        // The functions come first, as everything else may name them.
        let me = self.new_object(Proto::WasmInstance, Kind::Ordinary);
        let size = (at::FUNCS + m.code.len() * at::FUNC).div_ceil(16);
        let mut space = vec![Slot::default(); size].into_boxed_slice();
        let ctx: *mut Ctx = space.as_mut_ptr().cast();
        for i in 0..m.code.len() {
            let index = m.imported_funcs + i;
            let Some(code) = m.beginning(i) else { return Err(self.range_error("Out of memory")) };
            let of = m.numbers[m.funcs[index] as usize];
            let r = FuncRef { code: Cell::new(code), ctx, of, index: index as u32, owner: me, seen: Seen::none() };
            // SAFETY: there is room for all of them behind the context.
            unsafe { ctx.cast::<u8>().add(at::FUNCS + i * at::FUNC).cast::<FuncRef>().write(r) };
        }
        let func = |i: u32| match imports.get(i as usize) {
            Some(r) => *r as u64,
            // SAFETY: as above.
            None => unsafe { ctx.cast::<u8>().add(at::FUNCS + (i as usize - imports.len()) * at::FUNC) as u64 },
        };
        let value = |globals: &[Rc<Global>], s: &Start| start_value(globals, &func, s);
        for l in &m.memories[memories.len()..] {
            let o = self.new_memory(*l, None)?;
            let Kind::Wasm(Thing::Memory(x)) = self.heap.kind(o) else { unreachable!("just made") };
            memories.push(x.clone());
            objects.memories.push(o);
        }
        for (t, v) in &m.globals[globals.len()..] {
            let v = v.as_ref().map(|v| value(&globals, v)).unwrap_or_default();
            let o = self.new_global(*t, v, None);
            let Kind::Wasm(Thing::Global(x)) = self.heap.kind(o) else { unreachable!("just made") };
            globals.push(x.clone());
            objects.globals.push(o);
        }
        for (t, v) in &m.tables[tables.len()..] {
            let v = v.as_ref().map(|v| value(&globals, v)).unwrap_or_default();
            let o = self.new_table(t.of, t.limits, v, None)?;
            let Kind::Wasm(Thing::Table(x)) = self.heap.kind(o) else { unreachable!("just made") };
            tables.push(x.clone());
            objects.tables.push(o);
        }
        for t in &m.tags[tags.len()..] {
            let t = Rc::new(Tag { of: m.types[*t as usize].clone(), object: Cell::new(None) });
            objects.tags.push(self.tag_object(t.clone()));
            tags.push(t);
        }
        let elems: Vec<Vec<u64>> =
            m.elems.iter().map(|e| e.items.iter().map(|v| value(&globals, v).0[0]).collect()).collect();
        let places: Vec<u64> = m
            .elems
            .iter()
            .map(|e| &e.mode)
            .chain(m.datas.iter().map(|d| &d.mode))
            .map(|mode| if let Mode::Active(_, at) = mode { value(&globals, at).0[0] } else { 0 })
            .collect();
        let store = &raw mut *self.wasm().store;
        let x = Box::new(Instance {
            memory_list: memories.iter().map(|x| x.span.get()).collect(),
            table_list: tables.iter().map(|x| x.span()).collect(),
            global_list: globals.iter().map(|x| x.slot.get()).collect(),
            imports: imports.into(),
            space,
            module: m.clone(),
            memories,
            tables,
            tags,
            objects,
            datas: RefCell::new(vec![false; m.datas.len()]),
            elems: RefCell::new(elems),
            refs: self.wasm().refs.clone(),
        });
        let c = Ctx {
            store,
            imports: x.imports.as_ptr(),
            memories: x.memory_list.as_ptr(),
            tables: x.table_list.as_ptr(),
            globals: x.global_list.as_ptr(),
            first_memory: x.memory_list.first().copied().unwrap_or(std::ptr::null_mut()),
            instance: &*x,
            unused: 0,
        };
        // SAFETY: the space begins with a context.
        unsafe { ctx.write(c) };
        *self.heap.kind_mut(me) = Kind::Wasm(Thing::Instance(x));
        self.fill(me, m, &places, what)?;
        if let Some(f) = m.start {
            let Kind::Wasm(Thing::Instance(x)) = self.heap.kind(me) else { unreachable!("just made") };
            let f = x.func(f as usize);
            self.call_function(f, &[])?;
        }
        Ok(me)
    }

    /// Puts all segments where they belong.
    fn fill(&mut self, me: Obj, m: &Module, places: &[u64], what: &str) -> Res<()> {
        let Kind::Wasm(Thing::Instance(x)) = self.heap.kind(me) else { unreachable!("just made") };
        let ctx = x.ctx();
        let short = |l: Option<bool>, v: u64| if l == Some(true) { v } else { u64::from(v as u32) };
        let mut bad = None;
        for (i, e) in m.elems.iter().enumerate() {
            if let Mode::Active(t, _) = e.mode {
                let to = short(m.tables.get(t as usize).map(|t| t.0.limits.wide), places[i]);
                // SAFETY: a context with everything in it.
                if unsafe { table_init(ctx, to, 0, e.items.len() as u64, i as u64, t.into()) } == 0 {
                    bad = Some(format!("{what}: table initializer {i}: table index is out of bounds"));
                    break;
                }
            }
            if !matches!(e.mode, Mode::Passive) {
                x.elems.borrow_mut()[i] = Vec::new();
            }
        }
        if bad.is_none() {
            for (i, d) in m.datas.iter().enumerate() {
                let Mode::Active(n, _) = d.mode else { continue };
                let to = short(m.memories.get(n as usize).map(|l| l.wide), places[m.elems.len() + i]);
                // SAFETY: as above.
                if unsafe { memory_init(ctx, to, 0, d.bytes.len() as u64, i as u64, n.into()) } == 0 {
                    bad = Some(format!("{what}: data segment {i} is out of bounds"));
                    break;
                }
                x.datas.borrow_mut()[i] = true;
            }
        }
        match bad {
            Some(b) => Err(self.error(Proto::WasmRuntimeError, &b)),
            None => Ok(()),
        }
    }

    /// What an export is for scripts.
    pub(crate) fn export(&mut self, me: Obj, out: super::read::Out) -> Value {
        use super::read::Out;
        let Kind::Wasm(Thing::Instance(x)) = self.heap.kind(me) else { return Value::Undefined };
        let o = &x.objects;
        Value::Obj(match out {
            Out::Func(i) => {
                let f = x.func(i as usize);
                self.seen_function(f)
            }
            Out::Table(i) => o.tables[i as usize],
            Out::Memory(i) => o.memories[i as usize],
            Out::Global(i) => o.globals[i as usize],
            Out::Tag(i) => o.tags[i as usize],
        })
    }
}

/// Zeros that cost nothing until they are used.
fn zeroed(n: usize, spare: usize) -> Option<Vec<u8>> {
    if n + spare == 0 {
        return Some(Vec::new());
    }
    let layout = std::alloc::Layout::array::<u8>(n + spare).ok()?;
    // SAFETY: the size is not 0, and the vector gets exactly this memory.
    unsafe {
        let p = std::alloc::alloc_zeroed(layout);
        (!p.is_null()).then(|| Vec::from_raw_parts(p, n, n + spare))
    }
}

fn start_value(globals: &[Rc<Global>], func: &impl Fn(u32) -> u64, s: &Start) -> Slot {
    let mut stack: Vec<Slot> = Vec::new();
    for s in s {
        let v = match s {
            Step::I32(v) => Slot::of(u64::from(*v as u32)),
            Step::I64(v) => Slot::of(*v as u64),
            Step::F32(v) => Slot::of(u64::from(*v)),
            Step::F64(v) => Slot::of(*v),
            Step::V128(b) => {
                let n = u128::from_le_bytes(*b);
                Slot([n as u64, (n >> 64) as u64])
            }
            // SAFETY: only machine code of this thread changes it.
            Step::Global(g) => unsafe { *globals[*g as usize].slot.get() },
            Step::Null => Slot::default(),
            Step::Func(f) => Slot::of(func(*f)),
            Step::Plain(code) => {
                let (b, a) = (stack.pop().unwrap_or_default().0[0], stack.pop().unwrap_or_default().0[0]);
                let v = match code {
                    0x6A | 0x7C => a.wrapping_add(b),
                    0x6B | 0x7D => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                };
                Slot::of(if *code < 0x70 { u64::from(v as u32) } else { v })
            }
        };
        stack.push(v);
    }
    stack.pop().unwrap_or_default()
}

/// The function behind all exported ones: `data` says which.
fn call_export(vm: &mut Vm, c: Call) -> Res {
    let me = Value::Obj(c.callee);
    match vm.as_function(&me) {
        Some(f) if !f.is_null() => {
            let mut few = [const { Value::Undefined }; 4];
            let args = vm.args(c);
            if args.len() > few.len() {
                let args = args.to_vec();
                return vm.call_function(f, &args);
            }
            let n = args.len();
            few[..n].clone_from_slice(args);
            vm.call_function(f, &few[..n])
        }
        _ => Err(vm.type_error("not a function")),
    }
}

impl Module {
    /// The same module for the same bytes, as long as somebody has it.
    pub fn shared(bytes: &[u8]) -> super::Checked<Arc<Module>> {
        type All = HashMap<(usize, u64), std::sync::Weak<Module>>;
        static ALL: LazyLock<Mutex<All>> = LazyLock::new(Mutex::default);
        let mut h = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(bytes, &mut h);
        let key = (bytes.len(), std::hash::Hasher::finish(&h));
        let old = lock(&ALL).get(&key).and_then(std::sync::Weak::upgrade).filter(|m| *m.bytes == *bytes);
        if let Some(m) = old {
            return Ok(m);
        }
        let m = Arc::new(Module::new(bytes.into())?);
        let mut all = lock(&ALL);
        all.retain(|_, m| m.strong_count() > 0);
        all.insert(key, Arc::downgrade(&m));
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn places() {
        assert_eq!((offset_of!(Store, exit), offset_of!(Store, trap)), (0, 8));
        assert_eq!(offset_of!(Store, stack_limit), at::STACK_LIMIT);
        assert_eq!((offset_of!(Store, pending), offset_of!(Store, stop)), (at::PENDING, at::STOP));
        assert_eq!((offset_of!(Ctx, store), offset_of!(Ctx, imports)), (at::STORE, at::IMPORTS));
        assert_eq!((offset_of!(Ctx, memories), offset_of!(Ctx, tables)), (at::MEMORIES, at::TABLES));
        assert_eq!((offset_of!(Ctx, globals), offset_of!(Ctx, first_memory)), (at::GLOBALS, at::FIRST_MEMORY));
        assert_eq!((offset_of!(Span, base), offset_of!(Span, length)), (at::BASE, at::LENGTH));
        assert_eq!(offset_of!(FuncRef, code), at::CODE);
        assert_eq!((offset_of!(FuncRef, ctx), offset_of!(FuncRef, of)), (at::CONTEXT, at::TYPE));
    }
}
