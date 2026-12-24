//! What makes one object different from another.

use crate::code::Code;
use crate::heap::Marker;
use crate::value::{CellId, Key, Obj, Str, Value};
use crate::vm::{Call, SavedFrame, Vm};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

/// Either a value, or what was thrown.
pub type Res<X = Value> = Result<X, Value>;
pub type Native = fn(&mut Vm, Call) -> Res;

pub struct NativeFunction {
    pub f: Native,
    pub is_constructor: bool,
    /// Values the function carries with it, like the captures of a closure.
    pub data: Vec<Value>,
}

/// Remembers where a property was found last time.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub shape: u32,
    pub generation: u32,
    /// Only checked for inherited properties.
    pub epoch: u32,
    pub holder: u32,
    pub slot: u32,
}

impl Site {
    /// Like no object, not even one without a shape.
    pub const EMPTY: Site = Site { shape: u32::MAX - 2, generation: 0, epoch: 0, holder: u32::MAX, slot: 0 };
}

/// Shared code with what belongs to this page only.
pub struct Linked {
    pub code: Arc<Code>,
    pub consts: Vec<Value>,
    pub keys: Vec<Key>,
    pub sites: Vec<Cell<Site>>,
    pub children: Vec<OnceCell<Rc<Unlinked>>>,
    pub templates: RefCell<HashMap<u32, Obj>>,
    /// Which script or module the code belongs to.
    pub module: Option<u32>,
    /// How often it ran, and what machine code there is.
    pub heat: crate::jit::Heat,
    /// A call needs nothing but its arguments, maybe as a list, and a frame.
    pub simple: bool,
    /// `new` makes an ordinary object and calls it.
    pub makes: bool,
}

/// The code of a function that is running. The function is on the stack or in
/// its frame all the time, and keeps the code alive.
#[derive(Clone, Copy)]
pub struct CodeRef(std::ptr::NonNull<Linked>);

impl CodeRef {
    pub fn of(c: &Rc<Linked>) -> CodeRef {
        CodeRef(std::ptr::NonNull::from(&**c))
    }
}

impl std::ops::Deref for CodeRef {
    type Target = Linked;
    #[inline(always)]
    fn deref(&self) -> &Linked {
        // SAFETY: see above; nothing changes it but its own cells.
        unsafe { self.0.as_ref() }
    }
}

/// Code that this page may run. Most functions of a library never are, so the
/// rest is made at the first call.
pub struct Unlinked {
    pub code: Arc<Code>,
    pub module: Option<u32>,
    pub linked: OnceCell<Rc<Linked>>,
}

pub struct Closure {
    pub code: Rc<Unlinked>,
    pub captures: Rc<[CellId]>,
    pub home: Option<Obj>,
    /// Initializes the fields of new objects of this class.
    pub fields: Option<Obj>,
}

impl Closure {
    /// First byte of a `Kind` with a function, and where it has its address.
    pub(crate) fn in_kind() -> Option<(u8, i32)> {
        let source = crate::code::Source::new("", "");
        let empty = crate::parser::parse("", false).and_then(|p| crate::compiler::compile(&p, source)).ok()?;
        let code = Rc::new(Unlinked { code: empty, module: None, linked: OnceCell::new() });
        let c = Box::new(Closure { code, captures: Rc::default(), home: None, fields: None });
        let address = std::ptr::from_ref(&*c) as u64;
        let kind = Kind::Function(c);
        let words = crate::jit::words::<Kind, 4>(&kind);
        let at = words.iter().position(|w| *w == address)?;
        Some((words[0] as u8, at as i32 * 8))
    }
}

pub struct Bound {
    pub target: Obj,
    pub this: Value,
    pub args: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratorState {
    Start,
    Suspended,
    Running,
    Done,
}

/// A function that can stop in the middle: a generator or an `async` function.
pub struct Generator {
    pub state: GeneratorState,
    pub frame: Option<Box<SavedFrame>>,
    /// Of an `async` function.
    pub promise: Option<Obj>,
    /// Requests to an `async` generator: mode, value and promise.
    pub queue: VecDeque<(i32, Value, Obj)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

/// What happens when a promise is settled.
#[derive(Clone)]
pub enum Reaction {
    /// The function to call, if any, and the promise for its result.
    Then {
        fulfilled: Option<Obj>,
        rejected: Option<Obj>,
        resolve: Option<Obj>,
        reject: Option<Obj>,
        promise: Option<Obj>,
    },
    /// Goes on with an `async` function.
    Resume(Obj),
}

pub struct Promise {
    pub state: PromiseState,
    pub value: Value,
    pub reactions: Vec<Reaction>,
    pub handled: bool,
}

/// `Map` and `Set`: ordered, and safe to change while iterating.
#[derive(Default)]
pub struct Table {
    index: HashMap<TableKey, usize, crate::value::QuickHash>,
    pub entries: Vec<Option<(Value, Value)>>,
    /// Counts clean-ups, which move entries.
    pub live: usize,
}

#[derive(PartialEq, Eq, Hash)]
enum TableKey {
    Undefined,
    Null,
    Bool(bool),
    Num(u64),
    Str(Str),
    Sym(Key),
    Obj(Obj),
    BigInt(String),
}

impl TableKey {
    fn new(v: &Value) -> TableKey {
        match v {
            Value::Null => TableKey::Null,
            Value::Bool(b) => TableKey::Bool(*b),
            Value::Num(n) if *n == 0.0 => TableKey::Num(0),
            Value::Num(n) if n.is_nan() => TableKey::Num(f64::NAN.to_bits()),
            Value::Num(n) => TableKey::Num(n.to_bits()),
            Value::Str(s) => TableKey::Str(s.clone()),
            Value::Sym(k) => TableKey::Sym(*k),
            Value::Obj(o) => TableKey::Obj(*o),
            Value::BigInt(b) => TableKey::BigInt(b.to_string_radix(16)),
            _ => TableKey::Undefined,
        }
    }
}

impl Table {
    pub fn get(&self, k: &Value) -> Option<&Value> {
        let i = *self.index.get(&TableKey::new(k))?;
        self.entries[i].as_ref().map(|e| &e.1)
    }

    pub fn has(&self, k: &Value) -> bool {
        self.index.contains_key(&TableKey::new(k))
    }

    pub fn set(&mut self, k: Value, v: Value) {
        let key = TableKey::new(&k);
        if let Some(i) = self.index.get(&key) {
            if let Some(e) = &mut self.entries[*i] {
                e.1 = v;
            }
            return;
        }
        self.index.insert(key, self.entries.len());
        let k = if matches!(k, Value::Num(0.0)) { Value::Num(0.0) } else { k };
        self.entries.push(Some((k, v)));
        self.live += 1;
    }

    pub fn delete(&mut self, k: &Value) -> bool {
        let Some(i) = self.index.remove(&TableKey::new(k)) else { return false };
        self.entries[i] = None;
        self.live -= 1;
        // Holes at the end can go without disturbing anybody who iterates.
        while self.entries.last().is_some_and(Option::is_none) {
            self.entries.pop();
        }
        true
    }

    pub fn clear(&mut self) {
        self.index.clear();
        self.entries.iter_mut().for_each(|e| *e = None);
        self.live = 0;
    }

    /// Removes the holes once nobody can be iterating.
    pub fn compact(&mut self) {
        if self.entries.len() > 32 && self.live * 4 < self.entries.len() {
            self.entries.retain(Option::is_some);
            self.index = self.entries.iter().flatten().enumerate().map(|(i, e)| (TableKey::new(&e.0), i)).collect();
        }
    }
}

/// Built-in iterators. `None` as object means the end was reached.
pub struct Iter {
    pub object: Option<Obj>,
    pub next: usize,
    pub kind: IterKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterKind {
    ArrayKeys,
    ArrayValues,
    ArrayEntries,
    MapKeys,
    MapValues,
    MapEntries,
    SetValues,
    SetEntries,
    String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    I8,
    U8,
    U8Clamped,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    I64,
    U64,
}

impl Element {
    pub const ALL: [Element; 11] = {
        use Element::*;
        [I8, U8, U8Clamped, I16, U16, I32, U32, F32, F64, I64, U64]
    };

    pub fn size(self) -> usize {
        match self {
            Element::I8 | Element::U8 | Element::U8Clamped => 1,
            Element::I16 | Element::U16 => 2,
            Element::I32 | Element::U32 | Element::F32 => 4,
            Element::F64 | Element::I64 | Element::U64 => 8,
        }
    }
}

/// A view of an `ArrayBuffer`.
pub struct Typed {
    pub buffer: Obj,
    pub element: Element,
    pub offset: usize,
    pub length: usize,
}

type Getter = fn(&mut Vm, Obj, Key) -> Res<Option<Value>>;
type Setter = fn(&mut Vm, Obj, Key, &Value) -> Res<bool>;
type Deleter = fn(&mut Vm, Obj, Key) -> Res<bool>;

/// Objects of the embedding program, such as elements of a page.
pub struct HostClass {
    pub name: &'static str,
    /// Properties that come from outside. `None` means an ordinary one.
    pub get: Option<Getter>,
    /// Whether the value was taken.
    pub set: Option<Setter>,
    pub delete: Option<Deleter>,
    pub keys: Option<fn(&mut Vm, Obj) -> Vec<Key>>,
}

pub struct RegExp {
    pub source: Str,
    pub flags: Str,
    pub program: Rc<crate::regex::Program>,
}

/// The state of a `for … in` loop.
pub struct Names {
    pub object: Obj,
    pub keys: Vec<Key>,
    pub next: usize,
}

#[derive(Default)]
pub enum Kind {
    #[default]
    Ordinary,
    Global,
    /// Elements; everything else is a property.
    Array(Vec<Value>),
    Arguments(Vec<Value>),
    Function(Box<Closure>),
    Native(Box<NativeFunction>),
    Bound(Box<Bound>),
    Error,
    /// `new Number(1)` and the like.
    Primitive(Value),
    Date(f64),
    RegExp(Box<RegExp>),
    Map(Box<Table>),
    Set(Box<Table>),
    WeakMap(Box<HashMap<Obj, Value>>),
    WeakSet(Box<HashSet<Obj>>),
    WeakRef(Option<Obj>),
    Promise(Box<Promise>),
    Generator(Box<Generator>),
    Iter(Box<Iter>),
    Names(Box<Names>),
    /// Target and handler, until it is revoked.
    Proxy(Option<(Obj, Obj)>, bool),
    Buffer(Vec<u8>),
    Typed(Box<Typed>),
    DataView(Box<Typed>),
    /// All exports of a module.
    Namespace(Box<Vec<(Key, CellId)>>),
    Host(&'static HostClass, u64),
}

impl Kind {
    pub fn size(&self) -> usize {
        match self {
            Kind::Array(v) | Kind::Arguments(v) => v.capacity() * size_of::<Value>(),
            Kind::Function(c) => size_of::<Closure>() + c.captures.len() * 4,
            Kind::Native(_) => size_of::<NativeFunction>(),
            Kind::Map(t) | Kind::Set(t) => t.entries.capacity() * 72,
            Kind::Buffer(b) => b.capacity(),
            Kind::Generator(_) => 256,
            Kind::Promise(_) => 96,
            _ => 32,
        }
    }

    pub fn is_callable(&self) -> bool {
        matches!(self, Kind::Function(_) | Kind::Native(_) | Kind::Bound(_) | Kind::Proxy(_, true))
    }

    pub fn trace(&self, m: &mut Marker) {
        match self {
            Kind::Array(v) | Kind::Arguments(v) => m.values(v),
            Kind::Function(c) => {
                c.captures.iter().for_each(|c| m.cell(*c));
                c.home.iter().chain(&c.fields).for_each(|o| m.object(*o));
                trace_code(&c.code, m);
            }
            Kind::Native(n) => m.values(&n.data),
            Kind::Bound(b) => {
                m.object(b.target);
                m.value(&b.this);
                m.values(&b.args);
            }
            Kind::Primitive(v) => m.value(v),
            Kind::Map(t) | Kind::Set(t) => t.entries.iter().flatten().for_each(|(k, v)| {
                m.value(k);
                m.value(v);
            }),
            Kind::Promise(p) => {
                m.value(&p.value);
                p.reactions.iter().for_each(|r| r.trace(m));
            }
            Kind::Generator(g) => {
                g.frame.iter().for_each(|f| f.trace(m));
                g.promise.iter().for_each(|p| m.object(*p));
                g.queue.iter().for_each(|(_, v, p)| {
                    m.value(v);
                    m.object(*p);
                });
            }
            Kind::Iter(i) => i.object.iter().for_each(|o| m.object(*o)),
            Kind::Names(n) => {
                m.object(n.object);
                n.keys.iter().for_each(|k| m.key(*k));
            }
            Kind::Proxy(Some((a, b)), _) => {
                m.object(*a);
                m.object(*b);
            }
            Kind::Typed(t) | Kind::DataView(t) => m.object(t.buffer),
            Kind::Namespace(n) => n.iter().for_each(|(k, c)| {
                m.key(*k);
                m.cell(*c);
            }),
            _ => {}
        }
    }
}

pub fn trace_code(c: &Unlinked, m: &mut Marker) {
    if let Some(l) = c.linked.get() {
        trace_linked(l, m);
    }
}

pub fn trace_linked(c: &Linked, m: &mut Marker) {
    c.templates.borrow().values().for_each(|o| m.object(*o));
    if !c.heat.is_warm() || c.heat.traced.replace(m.generation) == m.generation {
        return;
    }
    if let Some(machine) = &*c.heat.machine.borrow() {
        m.shapes(&machine.shapes);
        machine.objects.iter().for_each(|o| m.object(*o));
    }
    // What is known about properties stays known where it matters.
    let current = |s: &Cell<Site>| {
        let site = s.get();
        (site.generation == m.generation && site.shape < Site::EMPTY.shape - 1).then_some(site)
    };
    let mut shapes = Vec::new();
    for op in &c.code.ops {
        if let crate::code::Op::SetProp(i) | crate::code::Op::DefineProp(i) = op
            && let Some(site) = current(&c.sites[*i as usize])
            && site.holder != u32::MAX
        {
            shapes.push(site.holder);
        }
    }
    for s in &c.sites {
        if let Some(mut site) = current(s) {
            shapes.push(site.shape);
            site.generation = m.generation.wrapping_add(1);
            s.set(site);
        }
    }
    m.shapes(&shapes);
}

impl Reaction {
    pub fn trace(&self, m: &mut Marker) {
        match self {
            Reaction::Then { fulfilled, rejected, resolve, reject, promise } => {
                [fulfilled, rejected, resolve, reject, promise].into_iter().flatten().for_each(|o| m.object(*o));
            }
            Reaction::Resume(o) => m.object(*o),
        }
    }
}
