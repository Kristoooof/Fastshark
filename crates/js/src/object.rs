//! What makes one object different from another.

use crate::code::Code;
use crate::heap::Marker;
use crate::value::{CellId, Key, Obj, Str, Value};
use crate::value::{HashMap, HashSet};
use crate::vm::{Call, SavedFrame, Vm};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// Either a value, or what was thrown.
pub type Res<X = Value> = Result<X, Value>;
pub type Native = fn(&mut Vm, Call) -> Res;

/// The short way to a property with a built-in function behind it. `None` if
/// the long one has to be taken.
pub type Quick = fn(&mut Vm, Obj) -> Option<Value>;

/// A getter that shows something an object keeps to itself: the property with
/// the first name holds another object, and that has the value with the second.
#[derive(Clone, Copy, Debug)]
pub struct Field(pub Key, pub Key);

pub struct NativeFunction {
    pub f: Native,
    pub quick: Option<Quick>,
    pub field: Option<Field>,
    pub is_constructor: bool,
    /// The world it belongs to, see `Vm::in_realm`.
    pub realm: u32,
    /// Values the function carries with it, like the captures of a closure.
    pub data: Vec<Value>,
}

/// Remembers where a property was found last time.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub shape: u32,
    /// Only checked for inherited properties.
    pub epoch: u32,
    pub holder: u32,
    pub slot: u32,
}

impl Site {
    /// Like no object, not even one without a shape.
    pub const EMPTY: Site = Site { shape: u32::MAX - 2, epoch: 0, holder: u32::MAX, slot: 0 };
}

/// A place in the source that names a property or a global variable.
pub struct Named {
    pub site: Cell<Site>,
    pub key: Key,
}

/// Shared code with what belongs to this page only. A page has tens of
/// thousands of functions and most of them run just a few times, so what every
/// call needs is next to each other: otherwise it would mostly wait for memory.
#[repr(C, align(64))]
pub struct Linked {
    pub ops: *const crate::code::Op,
    pub places: Box<[Named]>,
    pub consts: Box<[Value]>,
    pub locals: u32,
    pub realm: u32,
    /// How often it ran.
    pub count: Cell<u32>,
    /// How often it has to run until something changes: there might be machine
    /// code, or it should be made.
    pub next: Cell<u32>,
    /// Of a function with more of them, nothing is `simple`.
    pub params: u16,
    /// The first instruction that does something.
    pub first: u8,
    /// A call needs nothing but its arguments and a frame.
    pub plain: bool,
    /// `this` always becomes an object.
    pub loose: bool,
    /// The interpreter takes notes in `heat`.
    pub is_warm: Cell<bool>,
    /// There is machine code that starts at the beginning.
    pub is_ready: Cell<bool>,
    // From here on what is needed less often.
    /// Something has to be done before the first instruction.
    pub prepares: bool,
    /// The same as `plain`, but there may be a list of further arguments, and
    /// it is not behind a property.
    pub simple: bool,
    /// `new` makes an ordinary object and calls it.
    pub makes: bool,
    pub has_rest: bool,
    /// Needs nothing special but the list of its arguments.
    pub sees_args: bool,
    pub strict: bool,
    pub code: Arc<Code>,
    /// See `family`.
    pub children: OnceCell<Rc<Family>>,
    /// The objects of tagged templates, which few functions have.
    pub templates: RefCell<Vec<(u32, Obj)>>,
    /// The regular expressions in the source, compiled.
    pub regexes: Box<[OnceCell<RegExp>]>,
    /// Which script or module the code belongs to.
    pub module: Option<u32>,
    /// What machine code there is.
    pub heat: crate::jit::Heat,
}

/// All that a call looks at comes at once.
const _: () = assert!(std::mem::offset_of!(Linked, prepares) <= 64);
const _: () = assert!(size_of::<Linked>() <= 256);

/// The code of a function that is running. The function is on the stack or in
/// its frame all the time, and keeps the code alive.
#[derive(Clone, Copy)]
pub struct CodeRef(std::ptr::NonNull<Linked>);

impl CodeRef {
    pub fn of(c: &Rc<Linked>) -> CodeRef {
        CodeRef(std::ptr::NonNull::from(&**c))
    }

    /// # Safety
    /// It must be the code of a function that is running.
    pub unsafe fn to(l: *const Linked) -> CodeRef {
        // SAFETY: the caller's promise.
        CodeRef(unsafe { std::ptr::NonNull::new_unchecked(l.cast_mut()) })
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

/// The functions that are written directly inside of another one, or a program
/// on its own. Most functions of a library never run, so what is needed for
/// that is made at the first call, and until then a function costs nothing here
/// but a place.
pub struct Family {
    code: Arc<Code>,
    /// It is about the code itself and not about the functions inside of it.
    is_alone: bool,
    /// The world of the functions made of it, see `Vm::in_realm`.
    pub realm: u32,
    pub module: Option<u32>,
    linked: Box<[OnceCell<Rc<Linked>>]>,
    /// The last collection that came by.
    seen: Cell<u32>,
}

impl Family {
    fn code(&self, i: u32) -> &Arc<Code> {
        if self.is_alone { &self.code } else { &self.code.children[i as usize] }
    }

    pub fn member(self: Rc<Family>, i: u32) -> Unlinked {
        Unlinked { family: self, place: i }
    }

    /// Forgets about those that no function has any more, see
    /// `Marker::families`.
    fn forget(&self, generation: u32) {
        for l in &self.linked {
            if l.get().is_some_and(|l| l.heat.traced.get() != generation) {
                // SAFETY: nobody refers to it: whoever runs it has a function
                // on the stack, and so would have seen it.
                drop(unsafe { (*std::ptr::from_ref(l).cast_mut()).take() });
            }
        }
    }
}

/// Code that this page may run.
#[derive(Clone)]
pub struct Unlinked {
    family: Rc<Family>,
    place: u32,
}

impl Unlinked {
    pub fn is(&self, o: &Unlinked) -> bool {
        Rc::ptr_eq(&self.family, &o.family) && self.place == o.place
    }

    /// A program, which belongs to no function.
    pub fn alone(code: Arc<Code>, realm: u32, module: Option<u32>) -> Unlinked {
        let linked = Box::new([OnceCell::new()]);
        Rc::new(Family { code, is_alone: true, realm, module, linked, seen: Cell::new(0) }).member(0)
    }

    pub fn code(&self) -> &Arc<Code> {
        self.family.code(self.place)
    }

    pub fn linked(&self) -> &OnceCell<Rc<Linked>> {
        &self.family.linked[self.place as usize]
    }

    pub fn module(&self) -> Option<u32> {
        self.family.module
    }
}

impl Linked {
    /// The functions inside of it.
    pub fn family(&self) -> &Rc<Family> {
        self.children.get_or_init(|| {
            let linked = self.code.children.iter().map(|_| OnceCell::new()).collect();
            let (code, realm, module) = (self.code.clone(), self.realm, self.module);
            Rc::new(Family { code, is_alone: false, realm, module, linked, seen: Cell::new(0) })
        })
    }
}

const NEAR: usize = 4;

/// The variables that a function has taken along. A few of them need no memory
/// of their own.
#[repr(C, packed(4))]
pub struct Captures {
    /// The first one, either in `few` or in a `Box`. The function never leaves
    /// its own box.
    first: *const CellId,
    count: u32,
    few: [CellId; NEAR],
}

impl Drop for Captures {
    fn drop(&mut self) {
        if self.count as usize > NEAR {
            let l = std::ptr::slice_from_raw_parts_mut(self.first.cast_mut(), self.count as usize);
            // SAFETY: `Closure::new` made it from a box of this length.
            drop(unsafe { Box::from_raw(l) });
        }
    }
}

impl std::ops::Deref for Captures {
    type Target = [CellId];
    #[inline(always)]
    fn deref(&self) -> &[CellId] {
        // SAFETY: as many as there are, see `Closure::new`.
        unsafe { std::slice::from_raw_parts(self.first, self.count as usize) }
    }
}

/// A page has hundreds of thousands of them, so this is as small as possible.
pub struct Closure {
    family: Rc<Family>,
    /// Which one of the family.
    place: u32,
    /// The object of a method, or `NOBODY`.
    home: u32,
    /// `NOBODY`, `OWN`, or the object of `Extra::Fields`.
    extra: u32,
    pub captures: Captures,
}

const _: () = assert!(size_of::<Closure>() == 48);

const NOBODY: u32 = u32::MAX;
const OWN: u32 = NOBODY - 1;

/// What only a few functions have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extra {
    None,
    /// Initializes the fields of new objects of this class.
    Fields(Obj),
    /// Built in, and only for objects that come from its home.
    Own,
}

impl Closure {
    #[inline(always)]
    pub fn fields(&self) -> Option<Obj> {
        (self.extra < OWN).then_some(Obj(self.extra))
    }

    /// Whether it only works with objects that come from its home.
    #[inline(always)]
    pub fn is_own(&self) -> bool {
        self.extra == OWN
    }

    pub fn set_extra(&mut self, e: Extra) {
        self.extra = match e {
            Extra::None => NOBODY,
            Extra::Own => OWN,
            Extra::Fields(o) => o.0,
        };
    }

    #[inline(always)]
    pub fn home(&self) -> Option<Obj> {
        (self.home != NOBODY).then_some(Obj(self.home))
    }

    pub fn set_home(&mut self, o: Obj) {
        self.home = o.0;
    }

    pub fn code(&self) -> &Arc<Code> {
        self.family.code(self.place)
    }

    pub fn realm(&self) -> u32 {
        self.family.realm
    }

    pub fn module(&self) -> Option<u32> {
        self.family.module
    }

    /// What is there once it ran.
    #[inline(always)]
    pub fn when_linked(&self) -> &OnceCell<Rc<Linked>> {
        &self.family.linked[self.place as usize]
    }

    pub fn unlinked(&self) -> Unlinked {
        self.family.clone().member(self.place)
    }
}

/// A closure, and before it what every call needs. That way nobody has to wait
/// for the closure itself. Machine code reads it as well.
#[repr(C)]
pub struct Function {
    /// The way to `code.linked` for calls, null before the first one.
    linked: Cell<*const Linked>,
    first: *const CellId,
    closure: Box<Closure>,
}

impl std::ops::Deref for Function {
    type Target = Closure;
    #[inline(always)]
    fn deref(&self) -> &Closure {
        &self.closure
    }
}

impl std::ops::DerefMut for Function {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Closure {
        &mut self.closure
    }
}

impl From<Box<Closure>> for Function {
    #[inline(always)]
    fn from(closure: Box<Closure>) -> Function {
        let linked = Cell::new(closure.when_linked().get().map_or(std::ptr::null(), Rc::as_ptr));
        Function { linked, first: closure.captures.first, closure }
    }
}

impl Function {
    /// The first of the variables that it has taken along.
    #[inline(always)]
    pub fn upper(&self) -> *const u32 {
        self.first.cast()
    }

    /// The code, if it is ready to run.
    #[inline(always)]
    pub fn linked(&self) -> Option<CodeRef> {
        if let Some(l) = std::ptr::NonNull::new(self.linked.get().cast_mut()) {
            return Some(CodeRef(l));
        }
        self.find_linked()
    }

    fn find_linked(&self) -> Option<CodeRef> {
        // `code` keeps it, and never takes another one.
        let l = self.when_linked().get()?;
        self.linked.set(Rc::as_ptr(l));
        Some(CodeRef::of(l))
    }
}

impl Closure {
    /// A function with `count` variables, each of which `get` finds.
    #[inline(always)]
    pub fn new(code: Unlinked, count: usize, mut get: impl FnMut(usize) -> CellId) -> Box<Closure> {
        let mut c = Box::<Closure>::new_uninit();
        let to = c.as_mut_ptr();
        // SAFETY: every field is written, right where it stays. Copying parts
        // of it around would take longer than all the rest.
        unsafe {
            (&raw mut (*to).family).write(code.family);
            (&raw mut (*to).place).write(code.place);
            (&raw mut (*to).home).write(NOBODY);
            (&raw mut (*to).extra).write(NOBODY);
            let l = &raw mut (*to).captures;
            (&raw mut (*l).count).write(count as u32);
            let few = (&raw mut (*l).few).cast::<CellId>();
            if count <= NEAR {
                (0..NEAR).for_each(|i| few.add(i).write(if i < count { get(i) } else { CellId(0) }));
                (&raw mut (*l).first).write(few);
            } else {
                few.cast::<[CellId; NEAR]>().write([CellId(0); NEAR]);
                let many: Box<[CellId]> = (0..count).map(get).collect();
                (&raw mut (*l).first).write(Box::into_raw(many).cast());
            }
            c.assume_init()
        }
    }

    /// First byte of a `Kind` with a function, and where it has the addresses
    /// of its code and of its variables.
    pub(crate) fn in_kind() -> Option<(u8, [i32; 2])> {
        let source = crate::code::Source::new("", "");
        let empty = crate::parser::parse("", false).and_then(|p| crate::compiler::compile(&p, source)).ok()?;
        let c = Closure::new(Unlinked::alone(empty, 0, None), 0, |_| CellId(0));
        let address = std::ptr::from_ref(&*c) as u64;
        let kind = Kind::Function(c.into());
        let words = crate::jit::words::<Kind, 4>(&kind);
        let at = words.iter().position(|w| *w == address)?;
        let (at, first) = (at as i32 * 8, std::mem::offset_of!(Function, closure) as i32);
        let of = |o: usize| at - first + o as i32;
        let places = [std::mem::offset_of!(Function, linked), std::mem::offset_of!(Function, first)];
        Some((words[0] as u8, places.map(of)))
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
    pub is_async: bool,
    pub state: GeneratorState,
    pub frame: Option<Box<SavedFrame>>,
    /// Room for its values the next time it stops.
    pub spare: Vec<Value>,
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

/// The entries of a `Map` or `Set`, in the order in which they came. Each has a
/// number that never changes, by which iterators remember where they are. So
/// what was deleted can be cleaned up at any time.
#[derive(Default)]
pub struct Table {
    /// Places of entries, sorted into this list by hash. Empty while there are
    /// only a few.
    index: Vec<u32>,
    /// Places in the index that are not free, also of deleted entries.
    used: usize,
    pub entries: Vec<Option<(Value, Value)>>,
    /// Numbers of the entries, if they are not just one after the other.
    numbers: Vec<u32>,
    /// The number of the first entry.
    base: usize,
    /// Nothing is left before this place.
    first: usize,
    pub live: usize,
}

const FREE: u32 = u32::MAX;
const GONE: u32 = u32::MAX - 1;
/// So many entries are found by looking at each.
const FEW: usize = 8;

fn table_hash(v: &Value) -> usize {
    use std::hash::Hasher;
    let mut h = crate::value::QuickHasher::default();
    match v {
        Value::Num(n) if *n == 0.0 => h.write_u64(0),
        Value::Num(n) if n.is_nan() => h.write_u64(1),
        Value::Num(n) => h.write_u64(n.to_bits()),
        Value::Str(s) => h.write_u32(s.quick_hash()),
        Value::Obj(o) => h.write_u64(u64::from(o.0) | 1 << 40),
        Value::Sym(k) => std::hash::Hash::hash(k, &mut h),
        Value::Bool(b) => h.write_u64(2 + u64::from(*b)),
        Value::BigInt(b) => h.write_u64(b.low_u64()),
        _ => h.write_u64(4),
    }
    h.finish() as usize
}

impl Table {
    /// The place in the index, and the number of the entry.
    fn find(&self, k: &Value) -> Option<(usize, usize)> {
        let is_it = |i: usize| self.entries[i].as_ref().is_some_and(|e| e.0.same_value_zero(k));
        if self.live == 0 {
            return None;
        }
        if self.index.is_empty() {
            return (0..self.entries.len()).find(|i| is_it(*i)).map(|i| (0, i));
        }
        let mask = self.index.len() - 1;
        let mut at = table_hash(k) & mask;
        loop {
            match self.index[at] {
                FREE => return None,
                GONE => {}
                i if is_it(i as usize) => return Some((at, i as usize)),
                _ => {}
            }
            at = (at + 1) & mask;
        }
    }

    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.entries[self.find(k)?.1].as_ref().map(|e| &e.1)
    }

    pub fn has(&self, k: &Value) -> bool {
        self.find(k).is_some()
    }

    fn build_index(&mut self) {
        self.index.clear();
        self.used = 0;
        if self.entries.len() > FEW {
            self.index.resize(((self.live + 1) * 2).next_power_of_two().max(32), FREE);
            for i in 0..self.entries.len() {
                self.enter(i);
            }
        }
    }

    /// Puts an entry into the index, which has room.
    fn enter(&mut self, i: usize) {
        let Some((k, _)) = &self.entries[i] else { return };
        let mask = self.index.len() - 1;
        let mut at = table_hash(k) & mask;
        while self.index[at] != FREE {
            at = (at + 1) & mask;
        }
        self.index[at] = i as u32;
        self.used += 1;
    }

    pub fn set(&mut self, k: Value, v: Value) {
        if let Some((_, i)) = self.find(&k) {
            if let Some(e) = &mut self.entries[i] {
                e.1 = v;
            }
            return;
        }
        let k = if matches!(k, Value::Num(0.0)) { Value::Num(0.0) } else { k };
        if let Some(last) = self.numbers.last() {
            match last.checked_add(1) {
                Some(n) => self.numbers.push(n),
                // After four billion entries iterators may lose their place.
                None => (self.numbers, self.base) = (Vec::new(), 0),
            }
        }
        self.entries.push(Some((k, v)));
        self.live += 1;
        // There always has to be a free place, where a search ends.
        let is_tight = !self.index.is_empty() && (self.used + 1) * 4 > self.index.len() * 3;
        if is_tight || self.index.is_empty() && self.entries.len() > FEW {
            self.build_index();
        } else if !self.index.is_empty() {
            self.enter(self.entries.len() - 1);
        }
    }

    pub fn delete(&mut self, k: &Value) -> bool {
        let Some((at, i)) = self.find(k) else { return false };
        if let Some(place) = self.index.get_mut(at) {
            *place = GONE;
        }
        self.entries[i] = None;
        self.live -= 1;
        while self.entries.get(self.first).is_some_and(Option::is_none) {
            self.first += 1;
        }
        // Then the work is less than what filling the holes was.
        if self.entries.len() > 2 * self.live + 16 {
            self.compact();
        }
        true
    }

    pub fn clear(&mut self) {
        let next = self.number(self.entries.len());
        *self = Table { base: next, ..Table::default() };
    }

    /// The number of the entry at a place, or of the next one to come.
    fn number(&self, place: usize) -> usize {
        match self.numbers.get(place) {
            Some(n) => *n as usize,
            None => self.numbers.last().map_or(self.base + place, |n| *n as usize + 1),
        }
    }

    /// The first entry with this number or a later one, and the number to go
    /// on with after it.
    pub fn next_from(&self, number: usize) -> Option<(usize, &(Value, Value))> {
        let place = if self.numbers.is_empty() {
            number.saturating_sub(self.base)
        } else {
            self.numbers.partition_point(|n| (*n as usize) < number)
        };
        let place = place.max(self.first);
        let (i, e) = self.entries.iter().enumerate().skip(place).find_map(|(i, e)| Some((i, e.as_ref()?)))?;
        Some((self.number(i) + 1, e))
    }

    /// Removes the holes.
    fn compact(&mut self) {
        let holes = self.entries.len() - self.live;
        if self.numbers.is_empty() && self.first == holes {
            // As in a queue: the rest still has numbers one after the other.
            self.base += holes;
        } else if let Ok(end) = u32::try_from(self.number(self.entries.len())) {
            let all = (0..self.entries.len()).filter(|i| self.entries[*i].is_some());
            let mut numbers: Vec<u32> = all.map(|i| self.number(i) as u32).collect();
            // The numbers at the end were given away already.
            if numbers.last().is_none_or(|n| *n + 1 != end) {
                numbers.push(end - 1);
            }
            self.numbers = numbers;
        } else {
            return;
        }
        let keep = self.numbers.len();
        let last_is_hole = keep > self.live;
        self.entries.retain(Option::is_some);
        if last_is_hole {
            self.entries.push(None);
        }
        if self.entries.capacity() > 4 * self.entries.len() + 16 {
            self.entries.shrink_to(2 * self.entries.len());
        }
        self.first = 0;
        self.build_index();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Random changes, compared with a plain list. Iterators that are on their
    /// way see all that is left, and all that is new, once.
    #[test]
    fn tables() {
        let mut seed = 5u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        for round in 0..60 {
            let (mut t, mut list, mut count) = (Table::default(), Vec::<(u64, u64)>::new(), 0);
            // Iterators, with the number of the last change that they have seen.
            let mut going = [(0usize, 0u64); 3];
            let keys = [3, 12, 60, 900][round % 4];
            for _ in 0..3000 {
                let k = rnd(keys);
                let v = |n: u64| Value::Num(n as f64);
                match rnd(100) {
                    0 if round % 3 == 0 => {
                        t.clear();
                        list.clear();
                    }
                    0..50 => {
                        t.set(v(k), v(k + 1));
                        if list.iter().all(|e| e.0 != k) {
                            count += 1;
                            list.push((k, count));
                        }
                    }
                    50..80 => {
                        let known = list.iter().position(|e| e.0 == k);
                        assert_eq!(t.delete(&v(k)), known.map(|i| list.remove(i)).is_some());
                    }
                    80..90 if !list.is_empty() => {
                        // The oldest one, as in many caches.
                        let first = t.next_from(0).map(|(_, e)| e.0.clone()).expect("one");
                        assert!(first.same_value_zero(&v(list.remove(0).0)) && t.delete(&first));
                    }
                    _ => {
                        let g = rnd(3) as usize;
                        let wanted = list.iter().find(|e| e.1 > going[g].1);
                        let found = t.next_from(going[g].0);
                        assert_eq!(found.is_some(), wanted.is_some());
                        match (found, wanted) {
                            (Some((n, e)), Some(w)) => {
                                assert!(e.0.same_value_zero(&v(w.0)));
                                going[g] = (n, w.1);
                            }
                            _ => going[g] = (0, 0),
                        }
                    }
                }
                assert_eq!((t.live, t.has(&v(k))), (list.len(), list.iter().any(|e| e.0 == k)));
                assert!(t.entries.len() <= 2 * t.live + 18, "{} for {}", t.entries.len(), t.live);
                assert!(t.index.is_empty() || t.index.contains(&FREE));
            }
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
    F16,
}

impl Element {
    pub const ALL: [Element; 12] = {
        use Element::*;
        [I8, U8, U8Clamped, I16, U16, I32, U32, F32, F64, I64, U64, F16]
    };

    pub fn size(self) -> usize {
        match self {
            Element::I8 | Element::U8 | Element::U8Clamped => 1,
            Element::I16 | Element::U16 | Element::F16 => 2,
            Element::I32 | Element::U32 | Element::F32 => 4,
            Element::F64 | Element::I64 | Element::U64 => 8,
        }
    }

    /// Whether the values are big integers.
    pub fn is_big(self) -> bool {
        matches!(self, Element::I64 | Element::U64)
    }
}

/// A view of an `ArrayBuffer`.
pub struct Typed {
    pub buffer: Obj,
    pub element: Element,
    pub offset: usize,
    /// For machine code: 0 if `Vm::view` has to look at the buffer first.
    pub length: usize,
    /// `None` if it follows the length of the buffer.
    pub declared: Option<usize>,
}

type Getter = fn(&mut Vm, Obj, Key) -> Res<Option<Value>>;
type Setter = fn(&mut Vm, Obj, Key, &Value) -> Res<bool>;
type Deleter = fn(&mut Vm, Obj, Key) -> Res<bool>;

/// Objects of the embedding program, such as elements of a page.
/// The quick way into an object that is a list.
pub struct HostList {
    pub item: fn(&mut Vm, Obj, u32) -> Option<Value>,
    pub length: fn(&mut Vm, Obj) -> usize,
}

pub struct HostClass {
    pub name: &'static str,
    /// Properties that come from outside. `None` means an ordinary one.
    pub get: Option<Getter>,
    /// Whether the value was taken.
    pub set: Option<Setter>,
    pub delete: Option<Deleter>,
    pub keys: Option<fn(&mut Vm, Obj) -> Vec<Key>>,
    pub list: Option<HostList>,
}

#[derive(Clone)]
pub struct RegExp {
    pub source: Str,
    pub flags: Str,
    pub program: Rc<crate::regex::Program>,
}

/// The state of a `for … in` loop.
pub struct Names {
    pub object: Obj,
    /// As long as the object has this shape it has all of them.
    pub shape: u32,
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
    Function(Function),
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
    Buffer(crate::wasm::guard::Bytes),
    Shared(std::sync::Arc<crate::typed::Shared>),
    Temporal(Box<crate::builtins::temporal::Thing>),
    Typed(Box<Typed>),
    DataView(Box<Typed>),
    /// All exports of a module.
    Namespace(Box<Vec<(Key, CellId)>>),
    Host(&'static HostClass, u64),
    /// Something small with values that only the engine sees.
    Slots(Tag, Vec<Value>),
    /// A module, an instance, a memory…
    Wasm(crate::wasm::run::Thing),
}

/// What an object with `Kind::Slots` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    /// The iterator of `matchAll`: pattern, text, global and Unicode.
    Matches,
    /// `DisposableStack`: the list, and something more once it is closed.
    Disposer,
    /// The text of `JSON.rawJSON`.
    RawJson,
    /// `FinalizationRegistry`: the function and a `WeakMap` with the tokens.
    Registry,
    /// `map` and the like of an iterator, see `builtins::helpers`.
    Helper,
    /// What `Iterator.from` makes: the iterator and its `next`.
    Wrapped,
    AsyncDisposer,
}

impl Kind {
    pub fn size(&self) -> usize {
        match self {
            Kind::Array(v) | Kind::Arguments(v) => v.capacity() * size_of::<Value>(),
            Kind::Function(c) => size_of::<Closure>() + c.captures.len() * 4,
            Kind::Native(_) => size_of::<NativeFunction>(),
            Kind::Map(t) | Kind::Set(t) => t.entries.capacity() * 72,
            Kind::Buffer(b) => b.size(),
            Kind::Shared(s) => s.size(),
            Kind::Wasm(t) => t.size(),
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
            Kind::Array(v) | Kind::Arguments(v) | Kind::Slots(_, v) => m.values(v),
            Kind::Function(c) => {
                c.captures.iter().for_each(|c| m.cell(*c));
                c.home().into_iter().chain(c.fields()).for_each(|o| m.object(o));
                trace_family(&c.family, c.place, m);
            }
            Kind::Native(n) => m.values(&n.data),
            Kind::Wasm(t) => t.trace(m),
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
    trace_family(&c.family, c.place, m);
}

fn trace_family(f: &Rc<Family>, place: u32, m: &mut Marker) {
    if let Some(l) = f.linked[place as usize].get() {
        trace_linked(l, m);
        if !m.only_new && f.seen.replace(m.generation) != m.generation {
            m.families.push(f.clone());
        }
    }
}

/// After everything was traced: code that was only run by functions that are
/// gone goes as well, although others of its family are still there.
pub fn forget_code(families: &mut Vec<Rc<Family>>, generation: u32) {
    families.drain(..).for_each(|f| f.forget(generation));
}

pub fn trace_linked(c: &Linked, m: &mut Marker) {
    // Whatever code refers to is told to `Heap::keep`.
    if m.only_new {
        return;
    }
    if c.heat.traced.replace(m.generation) == m.generation {
        return;
    }
    c.templates.borrow().iter().for_each(|(_, o)| m.object(*o));
    // Machine code of inner functions waits for the next time one is made.
    if let Some(f) = c.children.get() {
        (0..f.linked.len() as u32).for_each(|i| trace_family(f, i, m));
    }
    if !c.is_warm.get() {
        return;
    }
    c.heat.trace(m);
    // What is known about properties stays known where it matters.
    // The numbers of those that are gone do no harm.
    let current = |s: &Cell<Site>| Some(s.get()).filter(|s| s.shape < Site::EMPTY.shape - 1);
    let mut shapes = Vec::new();
    for op in &c.code.ops {
        if let crate::code::Op::SetProp(i) | crate::code::Op::DefineProp(i) | crate::code::Op::MakeObject(_, i) = op
            && let Some(site) = current(&c.places[*i as usize].site)
            && site.holder != u32::MAX
        {
            shapes.push(site.holder);
        }
    }
    for Named { site: s, .. } in &c.places {
        shapes.extend(current(s).map(|s| s.shape));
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
