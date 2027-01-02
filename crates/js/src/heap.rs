//! Objects and their properties, and the garbage collector.
//!
//! Objects live in an arena and refer to each other by number. Collecting
//! marks everything reachable from the roots and frees the rest. A mistake in
//! the engine can thus at worst confuse a page, never corrupt memory.

use crate::gauge::{self, Gauge};
use crate::object::{Family, Kind};
use crate::objects::Objects;
use crate::region::Region;
use crate::slots::{MOST, NEAR, Slots};
use crate::value::{AtomKind, Atoms, CellId, Key, Obj, Str, Value, long_texts};
use std::cell::RefCell;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

/// A quick hash for keys and numbers, which nobody outside can choose.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|b| self.write_u32(u32::from(*b)));
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u32(u32::from(v));
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(v)).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u32(v as u32);
    }
    fn finish(&self) -> u64 {
        // The best bits are at the top, tables look at the bottom.
        self.0 ^ self.0 >> 32
    }
}

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// What may be done with a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Flags(u8);

impl Flags {
    pub const WRITABLE: Flags = Flags(1);
    pub const ENUMERABLE: Flags = Flags(2);
    pub const CONFIGURABLE: Flags = Flags(4);
    /// Of ordinary assignments.
    pub const ALL: Flags = Flags(7);
    /// Of built-in methods.
    pub const HIDDEN: Flags = Flags(5);
    pub const NONE: Flags = Flags(0);

    pub fn has(self, f: Flags) -> bool {
        self.0 & f.0 == f.0
    }

    pub fn set(self, f: Flags, on: bool) -> Flags {
        if on { Flags(self.0 | f.0) } else { Flags(self.0 & !f.0) }
    }
}

/// Names in the order they were added. A shape uses the first `len` of them,
/// so shapes that extend each other share one table.
#[derive(Default)]
struct Table {
    keys: Vec<(Key, Flags)>,
    /// Only for tables that are slow to search.
    index: HashMap<Key, u32>,
}

const LINEAR: usize = 8;

impl Table {
    fn find(&self, key: Key, len: usize) -> Option<usize> {
        if self.index.is_empty() {
            return self.keys[..len].iter().position(|k| k.0 == key);
        }
        self.index.get(&key).map(|i| *i as usize).filter(|i| *i < len)
    }

    fn push(&mut self, key: Key, flags: Flags) {
        self.keys.push((key, flags));
        if !self.index.is_empty() {
            // Also when the garbage collector has shortened the list.
            self.index.insert(key, self.keys.len() as u32 - 1);
        } else if self.keys.len() > LINEAR {
            self.index = self.keys.iter().enumerate().map(|(i, k)| (k.0, i as u32)).collect();
        }
    }

    fn shorten(&mut self, len: usize) {
        for (k, _) in self.keys.split_off(len.min(self.keys.len())) {
            self.index.remove(&k);
        }
    }
}

/// The shapes with one more property. Most have a single one, as an object
/// with many properties leaves a long row of shapes behind.
#[derive(Default)]
enum Next {
    #[default]
    None,
    One(Key, Flags, u32),
    Many(Box<HashMap<(Key, Flags), u32>>),
}

impl Next {
    #[inline]
    fn get(&self, key: Key, flags: Flags) -> Option<u32> {
        match self {
            Next::One(k, f, n) if *k == key && *f == flags => Some(*n),
            Next::Many(all) => all.get(&(key, flags)).copied(),
            _ => None,
        }
    }

    fn insert(&mut self, key: Key, flags: Flags, id: u32) {
        match self {
            Next::None => *self = Next::One(key, flags, id),
            Next::One(k, f, n) => {
                let both = [((*k, *f), *n), ((key, flags), id)];
                *self = Next::Many(Box::new(both.into_iter().collect()));
            }
            Next::Many(all) => drop(all.insert((key, flags), id)),
        }
    }

    fn retain(&mut self, mut is_alive: impl FnMut(u32) -> bool) {
        match self {
            Next::One(.., n) if !is_alive(*n) => *self = Next::None,
            Next::Many(all) => {
                all.retain(|_, n| is_alive(*n));
                if let (Some(((k, f), n)), true) = (all.iter().next(), all.len() < 2) {
                    *self = Next::One(*k, *f, *n);
                } else if all.is_empty() {
                    *self = Next::None;
                }
            }
            _ => {}
        }
    }
}

/// The layout of all objects that got the same properties in the same order.
struct Shape {
    /// Its number, by which objects and caches know it: the lower bits are its
    /// place, and the others say how often that was used before. So the number
    /// of one that is gone never means another one.
    id: u32,
    proto: Option<Obj>,
    table: Rc<RefCell<Table>>,
    len: u32,
    parent: u32,
    next: Next,
    /// Belongs to a single object, such as a prototype, and grows with it.
    unique: bool,
    /// All properties are listed, can be changed, and have ordinary names.
    plain: bool,
    marked: bool,
}

/// Objects used like a map, with many or with deleted properties.
#[derive(Default)]
pub struct Dictionary {
    index: HashMap<Key, u32>,
    entries: Vec<Option<(Key, Flags, Value)>>,
    proto: Option<Obj>,
}

const PLACE_BITS: u32 = 24;
/// Numbers above this mean something else, like `NO_SHAPE`.
const LAST_USE: u32 = 0xFD;

fn shape_place(id: u32) -> usize {
    (id & ((1 << PLACE_BITS) - 1)) as usize
}

/// Marks an object with a dictionary; such objects are never cached.
pub const NO_SHAPE: u32 = u32::MAX;
const MAX_SHAPED: usize = 512;

/// As large as a line of memory. Some have another one behind it for their
/// first properties, see `objects`.
#[repr(C, align(64))]
pub struct Object {
    pub shape: u32,
    /// Values in the order of the shape.
    pub slots: Slots,
    pub extensible: bool,
    /// Elements of arrays: cannot be deleted, and cannot be changed.
    pub sealed: bool,
    pub frozen: bool,
    /// Other objects inherit from it, so changes affect cached lookups.
    is_proto: bool,
    /// One of the built-in prototypes, of which more is remembered.
    is_core: bool,
    /// The name, length and prototype of a function that nobody asked for yet.
    pub lazy: bool,
    /// A list underneath, but `Array.isArray` must not say so.
    pub disguised: bool,
    age: Age,
    dictionary: Option<Box<Dictionary>>,
    pub kind: Kind,
}

struct Cell {
    value: Value,
    age: Age,
}

/// Most objects are of no use any more soon after they were made. So those
/// that are new are looked through often, and the others rarely.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Age {
    /// Made since the last collection.
    New,
    Old,
    /// Old, but changed since the last collection, so it may be the only one
    /// that knows something new.
    Changed,
}

/// A found property.
#[derive(Clone, Debug)]
pub struct Slot {
    pub value: Value,
    pub flags: Flags,
}

/// Collects what is still in use.
#[derive(Default)]
pub struct Marker {
    objects: Vec<Obj>,
    cells: Vec<CellId>,
    shapes: Vec<u32>,
    keys: Vec<Key>,
    /// Objects of the embedding program that live and die together.
    groups: Vec<Vec<Obj>>,
    group_of: HashMap<Obj, usize>,
    /// What belongs to worlds that are only there for what still uses them,
    /// by their number.
    dormant: HashMap<u32, Marker>,
    /// Whose code ran, for `forget_code`.
    pub families: Vec<Rc<Family>>,
    /// `Heap::generation` while this is at work.
    pub generation: u32,
    /// Whether this is only about new objects.
    pub only_new: bool,
}

impl Marker {
    /// If one of these is alive, all are.
    pub fn group(&mut self, all: Vec<Obj>) {
        let n = self.groups.len();
        self.group_of.extend(all.iter().map(|o| (*o, n)));
        self.groups.push(all);
    }

    /// `all` is alive if anything of this world is.
    pub fn dormant(&mut self, world: u32, all: Marker) {
        self.dormant.insert(world, all);
    }

    /// Something of this world is in use.
    #[inline]
    pub fn world(&mut self, world: u32) {
        if !self.dormant.is_empty()
            && let Some(m) = self.dormant.remove(&world)
        {
            self.objects.extend(m.objects);
            self.cells.extend(m.cells);
            self.shapes.extend(m.shapes);
            self.keys.extend(m.keys);
            m.groups.into_iter().for_each(|g| self.group(g));
        }
    }

    pub fn value(&mut self, v: &Value) {
        match v {
            Value::Obj(o) => self.objects.push(*o),
            Value::Cell(c) => self.cells.push(*c),
            Value::Sym(k) => self.keys.push(*k),
            Value::Accessor(g, s) => self.objects.extend(g.iter().chain(s).map(|f| f.obj())),
            _ => {}
        }
    }
    /// Machine code knows them by number.
    pub fn shapes(&mut self, all: &[u32]) {
        self.shapes.extend(all);
    }
    pub fn object(&mut self, o: Obj) {
        self.objects.push(o);
    }
    pub fn cell(&mut self, c: CellId) {
        self.cells.push(c);
    }
    pub fn key(&mut self, k: Key) {
        self.keys.push(k);
    }
    pub fn values<'a>(&mut self, v: impl IntoIterator<Item = &'a Value>) {
        v.into_iter().for_each(|v| self.value(v));
    }
}

pub struct Heap {
    objects: Objects,
    /// What there is, what of it are buffers, and what may be garbage.
    gauges: [Gauge; 4],
    /// Bytes of buffers after the last full collection.
    buffers: usize,
    /// Free places, without and with room for properties.
    free: [Vec<u32>; 2],
    cells: Region<Option<Cell>>,
    free_cells: Vec<u32>,
    shapes: Vec<Option<Shape>>,
    /// Only their numbers, or `NO_SHAPE`: to ask whether one is still there
    /// takes much less memory that way.
    alive_shapes: Vec<u32>,
    free_shapes: Vec<u32>,
    /// The empty shape for every prototype.
    roots: HashMap<Option<Obj>, u32>,
    pub atoms: Atoms,
    /// Changes whenever an inherited property might be found elsewhere.
    pub epoch: u32,
    /// One bit for each key, see `seek`.
    sought: Vec<u64>,
    /// Number of collections; shapes get new numbers afterwards.
    pub generation: u32,
    /// Bytes allocated since the last collection, roughly.
    pub debt: usize,
    /// The same since the last full collection, without what was freed again.
    grown: usize,
    /// When to look for garbage among what is new.
    soon: usize,
    new: Vec<u32>,
    new_cells: Vec<u32>,
    changed: Vec<u32>,
    changed_cells: Vec<u32>,
    /// Of objects and cells, for looking through what is new. All closed
    /// in the meantime.
    open: (Open, Open),
    /// New objects that something refers to which only full collections see.
    kept: Vec<Obj>,
    limit: usize,
    /// Rather look for garbage more often than let it pile up.
    thrifty: bool,
    /// What was alive after the last collection.
    live: usize,
    /// Collect when long strings take more than this, and how much those did
    /// that stayed.
    texts: usize,
    live_texts: usize,
}

/// The world that an object of the embedding program belongs to: its number
/// is the upper half of what the program keeps there.
pub fn world_of(id: u64) -> u32 {
    (id >> 32) as u32
}

const MIN_LIMIT: usize = 64 << 20;
/// Little enough to stay in the cache of a processor core.
const NURSERY: usize = 1 << 20;
const TEXT_ROOM: usize = 64 << 20;

/// One bit for each place in the heap: whether the collector still has to look
/// there. To ask the object itself means to wait for it, and most of them were
/// seen before or are not new.
#[derive(Default)]
struct Open(Vec<u64>);

impl Open {
    fn all(n: usize) -> Open {
        Open(vec![u64::MAX; n.div_ceil(64)])
    }

    /// Opens these among `n`.
    fn open(&mut self, all: impl Iterator<Item = u32>, n: usize) {
        self.0.resize(n.div_ceil(64).max(self.0.len()), 0);
        all.for_each(|i| self.0[i as usize / 64] |= 1 << (i % 64));
    }

    fn has(&self, i: u32) -> bool {
        self.0.get(i as usize / 64).is_some_and(|w| w >> (i % 64) & 1 == 1)
    }

    /// All that are still open among the first `n`.
    fn rest(&self, n: usize) -> impl Iterator<Item = u32> {
        let bits = |(i, w): (usize, &u64)| {
            let mut w = *w;
            std::iter::from_fn(move || {
                let bit = (w != 0).then(|| w.trailing_zeros())?;
                w &= w - 1;
                Some(i as u32 * 64 + bit)
            })
        };
        self.0.iter().enumerate().flat_map(bits).take_while(move |i| (*i as usize) < n)
    }

    /// Whether it was open. It is not any more.
    #[inline(always)]
    fn close(&mut self, i: u32) -> bool {
        let Some(w) = self.0.get_mut(i as usize / 64) else { return false };
        let was = *w >> (i % 64) & 1 == 1;
        *w &= !(1 << (i % 64));
        was
    }
}

/// The next ones to look at. While the first of them come from memory, there
/// is something to do for others.
#[derive(Default)]
struct Soon {
    all: [Option<u32>; 8],
    at: usize,
}

impl Soon {
    #[inline]
    fn object(&mut self, all: &mut Vec<Obj>, open: &mut Open, places: &Objects) -> Option<Obj> {
        let next = || all.pop().map(|o| (o.0, places.bit(o)));
        self.pop(next, open, |i| places.address(i)).map(Obj)
    }

    #[inline]
    fn cell(&mut self, all: &mut Vec<CellId>, open: &mut Open, places: &[Option<Cell>]) -> Option<u32> {
        self.pop(|| all.pop().map(|c| (c.0, c.0)), open, |i| places.as_ptr().wrapping_add(i as usize).cast())
    }

    /// `next` gives numbers and their bits.
    #[inline]
    fn pop(
        &mut self,
        mut next: impl FnMut() -> Option<(u32, u32)>,
        open: &mut Open,
        address: impl Fn(u32) -> *const u8,
    ) -> Option<u32> {
        // Once around, and the first one that went in.
        for _ in 0..=self.all.len() {
            let new = loop {
                match next() {
                    Some((_, bit)) if !open.close(bit) => {}
                    n => break n.map(|n| n.0),
                }
            };
            if let Some(i) = new {
                ask_for(address(i));
            }
            let old = std::mem::replace(&mut self.all[self.at], new);
            self.at = (self.at + 1) % self.all.len();
            if old.is_some() {
                return old;
            }
        }
        None
    }
}

/// Tells the processor that this will be needed.
#[inline(always)]
fn ask_for(at: *const u8) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: this only is a hint.
    unsafe {
        use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        let at = at.cast::<i8>();
        _mm_prefetch::<_MM_HINT_T0>(at);
        _mm_prefetch::<_MM_HINT_T0>(at.wrapping_add(64));
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = at;
}

impl Heap {
    /// Size of a cell, and where its value is.
    pub(crate) fn cell_layout() -> Option<(i64, i32)> {
        (size_of::<Option<Cell>>() == size_of::<Cell>())
            .then_some((size_of::<Cell>() as i64, std::mem::offset_of!(Cell, value) as i32))
    }

    /// Where the objects and the shared variables are.
    pub(crate) fn places(&self) -> (usize, usize) {
        (self.objects.start(), self.cells.as_ptr() as usize)
    }

    /// Where the dictionary of an object is, where its entries are in there, and
    /// of an entry its size and the places of its key and its value.
    pub(crate) fn dictionary_places() -> Option<[i32; 5]> {
        type Entry = (Key, Flags, Value);
        // Otherwise there is something in front.
        (size_of::<Option<Entry>>() == size_of::<Entry>()).then_some([
            std::mem::offset_of!(Object, dictionary) as i32,
            std::mem::offset_of!(Dictionary, entries) as i32,
            size_of::<Entry>() as i32,
            std::mem::offset_of!(Entry, 0) as i32,
            std::mem::offset_of!(Entry, 2) as i32,
        ])
    }

    /// Where an object says whether it can have more properties.
    pub(crate) const EXTENSIBLE: usize = std::mem::offset_of!(Object, extensible);

    /// Whether objects of this shape may be prototypes.
    pub(crate) fn is_unique(&self, shape: u32) -> bool {
        self.shape(shape).unique
    }

    /// Where objects and cells have their age.
    pub(crate) fn age_places() -> (i32, i32) {
        (std::mem::offset_of!(Object, age) as i32, std::mem::offset_of!(Cell, age) as i32)
    }

    pub fn new(atoms: Atoms) -> Heap {
        Heap {
            objects: Objects::new(),
            free: Default::default(),
            cells: Region::new(),
            free_cells: Vec::new(),
            shapes: Vec::new(),
            alive_shapes: Vec::new(),
            free_shapes: Vec::new(),
            roots: HashMap::default(),
            atoms,
            epoch: 0,
            sought: Vec::new(),
            generation: 1,
            debt: 0,
            grown: 0,
            soon: NURSERY,
            new: Vec::new(),
            new_cells: Vec::new(),
            changed: Vec::new(),
            changed_cells: Vec::new(),
            open: Default::default(),
            kept: Vec::new(),
            limit: MIN_LIMIT,
            thrifty: false,
            live: 0,
            texts: TEXT_ROOM,
            gauges: [&gauge::OBJECTS, &gauge::BUFFERS, &gauge::TEXTS, &gauge::GARBAGE].map(Gauge::new),
            buffers: 0,
            live_texts: 0,
        }
    }

    // ---- Objects ----

    #[inline(always)]
    pub fn get(&self, o: Obj) -> &Object {
        self.objects.get(o.0).expect("object is alive")
    }

    #[inline(always)]
    pub fn get_mut(&mut self, o: Obj) -> &mut Object {
        let object = self.objects.get_mut(o.0).expect("object is alive");
        if object.age == Age::Old {
            object.age = Age::Changed;
            self.changed.push(o.0);
        }
        object
    }

    /// The property that an object of this kind always has first, if it is an
    /// ordinary one that can be written.
    pub fn first_slot(&self, o: Obj, key: Key) -> Option<&Value> {
        let object = self.get(o);
        if object.shape == NO_SHAPE {
            return None;
        }
        let t = self.shape(object.shape).table.borrow();
        let is_it = t.keys.first().is_some_and(|k| k.0 == key && k.1.has(Flags::WRITABLE));
        object.slots.first().filter(|v| is_it && !matches!(v, Value::Accessor(..)))
    }

    /// Whether it could be written there.
    pub fn set_first_slot(&mut self, o: Obj, key: Key, v: Value) -> bool {
        if self.first_slot(o, key).is_none() {
            return false;
        }
        self.get_mut(o).slots[0] = v;
        true
    }

    /// Something that is no object refers to this one, and `collect_new` does
    /// not look there.
    pub fn keep(&mut self, o: Obj) {
        self.kept.push(o);
    }

    /// Lets two objects take each other's place, for everybody who has them.
    pub fn exchange(&mut self, a: Obj, b: Obj) {
        if a == b {
            return;
        }
        // Both count as changed from here on.
        let (x, y) = (std::ptr::from_mut(self.get_mut(a)), std::ptr::from_mut(self.get_mut(b)));
        // SAFETY: they are different objects, and nothing moves the list of
        // objects in between.
        // How old they are goes with the place, and so does the room for
        // properties.
        unsafe {
            (*x).slots.leave();
            (*y).slots.leave();
            std::ptr::swap(x, y);
            std::mem::swap(&mut (*x).age, &mut (*y).age);
            [(a, x), (b, y)]
                .into_iter()
                .filter(|(o, _)| self.objects.is_roomy(o.0))
                .for_each(|(_, o)| (*o).slots.come_near());
        }
        self.kept.extend([a, b]);
        self.next_epoch();
    }

    #[inline(always)]
    pub fn kind(&self, o: Obj) -> &Kind {
        &self.get(o).kind
    }

    #[inline(always)]
    pub fn kind_mut(&mut self, o: Obj) -> &mut Kind {
        &mut self.get_mut(o).kind
    }

    pub fn alloc(&mut self, proto: Option<Obj>, kind: Kind) -> Obj {
        let shape = self.root_shape(proto);
        self.alloc_shaped(shape, kind)
    }

    /// `shape` belongs to a prototype and has no properties.
    pub fn alloc_shaped(&mut self, shape: u32, kind: Kind) -> Obj {
        self.alloc_with(shape, Heap::room_for(&kind), || kind)
    }

    /// For how many properties there should be room. Others than these mostly
    /// have none of their own.
    pub fn room_for(kind: &Kind) -> usize {
        usize::from(matches!(kind, Kind::Ordinary | Kind::Error | Kind::Host(..) | Kind::Arguments(_)))
    }

    /// The same where the caller makes the kind only when its place is known,
    /// so that it is written right there. `room` is for how many properties.
    #[inline(always)]
    pub fn alloc_with(&mut self, shape: u32, room: usize, kind: impl FnOnce() -> Kind) -> Obj {
        let is_near = (1..=NEAR).contains(&room);
        let i = match self.free[usize::from(is_near)].pop() {
            Some(i) => i,
            None => self.objects.add(is_near),
        };
        self.new.push(i);
        const { assert!(size_of::<Option<Object>>() == size_of::<Object>()) };
        let to = self.objects.place(i).cast::<Object>();
        // SAFETY: there is nothing in it that would have to be dropped, and
        // every field is written. An object that is there looks the same with
        // and without the `Option`, as the sizes are the same. One by one,
        // because the processor waits when it has to copy what was only just
        // written in parts.
        unsafe {
            (&raw mut (*to).shape).write(shape);
            Slots::begin(&raw mut (*to).slots, is_near, room);
            (&raw mut (*to).dictionary).write(None);
            (&raw mut (*to).kind).write(kind());
            (&raw mut (*to).extensible).write(true);
            (&raw mut (*to).sealed).write(false);
            (&raw mut (*to).frozen).write(false);
            (&raw mut (*to).is_proto).write(false);
            (&raw mut (*to).is_core).write(false);
            (&raw mut (*to).lazy).write(false);
            (&raw mut (*to).disguised).write(false);
            (&raw mut (*to).age).write(Age::New);
            let size = if is_near { 2 * size_of::<Object>() } else { size_of::<Object>() + (*to).slots.far() };
            self.debt += size + (*to).kind.size();
        }
        Obj(i)
    }

    /// A page that is set up makes less than one that is being built, and it
    /// may stay open for hours.
    pub fn be_thrifty(&mut self) {
        self.thrifty = true;
        self.limit = self.limit_now();
        self.texts = self.texts_now();
    }

    fn texts_now(&self) -> usize {
        if self.thrifty { self.live_texts * 3 / 2 + TEXT_ROOM / 4 } else { self.live_texts * 2 + TEXT_ROOM }
    }

    fn limit_now(&self) -> usize {
        if self.thrifty { (self.live / 2).max(MIN_LIMIT / 4) } else { self.live.max(MIN_LIMIT) }
    }

    /// Says how much there is now, with what nobody needs any more.
    pub fn tell(&self) {
        // Most that came since then goes again.
        // Variables, shapes and names, of which only the last is a guess.
        let more = self.cells.len() * size_of::<Option<Cell>>()
            + self.shapes.len() * size_of::<Option<Shape>>()
            + self.atoms.len() * 120;
        let all = [self.live - self.buffers + more, self.buffers, long_texts(), self.grown + self.debt];
        self.gauges.iter().zip(all).for_each(|(g, n)| g.set(n));
    }

    /// Whether enough has happened that looking for garbage pays off.
    pub fn is_worn(&self) -> bool {
        self.grown + self.debt > (self.live / 8).max(2 << 20)
            || long_texts() > self.live_texts + self.live_texts / 8 + (2 << 20)
    }

    /// Gives back what the tables have in reserve, once a page is set up.
    pub fn shrink(&mut self) {
        self.objects.shrink_to_fit();
        let objects = &self.objects;
        for free in &mut self.free {
            free.retain(|i| objects.is_there(*i));
            // The lowest first, so that the end gets empty some day.
            free.sort_unstable_by(|a, b| b.cmp(a));
            free.shrink_to_fit();
        }
        self.cells.shrink_to_fit();
        self.shapes.shrink_to_fit();
        self.objects.iter_mut().for_each(|o| o.slots.shrink_to_fit());
        self.free_cells.sort_unstable_by(|a, b| b.cmp(a));
        self.free_cells.shrink_to_fit();
        for s in self.shapes.iter_mut().flatten() {
            if let Next::Many(all) = &mut s.next {
                all.shrink_to_fit();
            }
            let mut t = s.table.borrow_mut();
            t.keys.shrink_to_fit();
            t.index.shrink_to_fit();
        }
        for o in self.objects.iter_mut() {
            match &mut o.kind {
                Kind::Array(v) | Kind::Arguments(v) => v.shrink_to_fit(),
                _ => {}
            }
        }
    }

    pub fn is_live(&self, o: Obj) -> bool {
        self.objects.get(o.0).is_some()
    }

    pub fn object_size(&self) -> usize {
        size_of::<Object>()
    }

    pub fn object_count(&self) -> usize {
        self.objects.len() - self.free.iter().map(Vec::len).sum::<usize>()
    }

    // ---- Shared variables ----

    pub fn new_cell(&mut self, value: Value) -> CellId {
        self.debt += size_of::<Cell>();
        let cell = Some(Cell { value, age: Age::New });
        match self.free_cells.pop() {
            Some(i) => {
                self.cells[i as usize] = cell;
                self.new_cells.push(i);
                CellId(i)
            }
            None => {
                self.cells.push(cell);
                let i = self.cells.len() as u32 - 1;
                self.new_cells.push(i);
                CellId(i)
            }
        }
    }

    #[inline(always)]
    pub fn cell(&self, c: CellId) -> &Value {
        &self.cells[c.0 as usize].as_ref().expect("cell is alive").value
    }

    #[inline(always)]
    pub fn set_cell(&mut self, c: CellId, v: Value) {
        let cell = self.cells[c.0 as usize].as_mut().expect("cell is alive");
        cell.value = v;
        if cell.age == Age::Old {
            cell.age = Age::Changed;
            self.changed_cells.push(c.0);
        }
    }

    // ---- Shapes ----

    fn shape(&self, id: u32) -> &Shape {
        self.shapes[shape_place(id)].as_ref().expect("shape is alive")
    }

    fn shape_mut(&mut self, id: u32) -> &mut Shape {
        self.shapes[shape_place(id)].as_mut().expect("shape is alive")
    }

    /// Whether this number still means a shape.
    pub fn is_shape(&self, id: u32) -> bool {
        self.alive_shapes.get(shape_place(id)) == Some(&id)
    }

    fn add_shape(&mut self, mut s: Shape) -> u32 {
        self.debt += size_of::<Shape>();
        let id = self.free_shapes.pop().unwrap_or(self.shapes.len() as u32);
        // That many need more memory than a page may have.
        assert!(id != 1 << PLACE_BITS, "too many shapes");
        s.id = id;
        match self.shapes.get_mut(shape_place(id)) {
            Some(place) => *place = Some(s),
            None => self.shapes.push(Some(s)),
        }
        self.alive_shapes.resize(self.shapes.len(), NO_SHAPE);
        self.alive_shapes[shape_place(id)] = id;
        id
    }

    pub fn root_shape(&mut self, proto: Option<Obj>) -> u32 {
        if let Some(s) = self.roots.get(&proto) {
            return *s;
        }
        if let Some(p) = proto {
            self.become_proto(p);
        }
        let s = self.add_shape(Shape {
            id: 0,
            proto,
            table: Rc::default(),
            len: 0,
            parent: NO_SHAPE,
            next: Next::None,
            unique: false,
            plain: true,
            marked: false,
        });
        self.roots.insert(proto, s);
        s
    }

    fn become_proto(&mut self, o: Obj) {
        if !std::mem::replace(&mut self.get_mut(o).is_proto, true) {
            self.make_unique(o);
            // Caches know prototypes by number.
            self.kept.push(o);
        }
    }

    /// Gives an object its own shape. Without it, every property of a
    /// prototype would leave a shape behind that nothing else ever has.
    pub fn make_unique(&mut self, o: Obj) {
        let object = self.get(o);
        match &object.dictionary {
            None if !self.shape(object.shape).unique => {
                let proto = self.proto(o);
                self.renew(o, proto, None);
            }
            // Once more in order, others can remember where things are.
            Some(d) if d.index.len() < MAX_SHAPED && matches!(object.kind, Kind::Ordinary | Kind::Function(_)) => {
                self.settle(o);
            }
            _ => {}
        }
    }

    /// Turns a dictionary into a shape of its own.
    fn settle(&mut self, o: Obj) {
        let Some(d) = self.get_mut(o).dictionary.take() else { return };
        let mut t = Table::default();
        for (key, flags, value) in d.entries.into_iter().flatten() {
            t.push(key, flags);
            self.get_mut(o).slots.push(value);
        }
        self.give_shape(o, d.proto, t);
        self.changed(o);
    }

    /// A new shape of its own, with another prototype or other flags.
    fn renew(&mut self, o: Obj, proto: Option<Obj>, change: Option<(usize, Flags)>) {
        if let Some(p) = proto {
            self.become_proto(p);
        }
        let mut t = Table::default();
        for (i, (k, f)) in self.shaped_keys(o).into_iter().enumerate() {
            t.push(k, change.filter(|c| c.0 == i).map_or(f, |c| c.1));
        }
        self.give_shape(o, proto, t);
    }

    fn give_shape(&mut self, o: Obj, proto: Option<Obj>, t: Table) {
        let len = t.keys.len() as u32;
        let table = Rc::new(RefCell::new(t));
        let shape = self.add_shape(Shape {
            id: 0,
            proto,
            table,
            len,
            parent: NO_SHAPE,
            next: Next::None,
            unique: true,
            plain: false,
            marked: false,
        });
        self.get_mut(o).shape = shape;
    }

    /// The shape with one more property.
    fn extend(&mut self, id: u32, key: Key, flags: Flags) -> u32 {
        let s = self.shape(id);
        if s.unique {
            s.table.borrow_mut().push(key, flags);
            self.shape_mut(id).len += 1;
            return id;
        }
        if let Some(n) = s.next.get(key, flags) {
            return n;
        }
        let (proto, len, was_plain) = (s.proto, s.len as usize, s.plain);
        let table = if s.table.borrow().keys.len() == len {
            s.table.clone()
        } else {
            // Somebody else already continued differently from here.
            let mut t = Table::default();
            s.table.borrow().keys[..len].iter().for_each(|(k, f)| t.push(*k, *f));
            Rc::new(RefCell::new(t))
        };
        table.borrow_mut().push(key, flags);
        let next = Next::None;
        let plain = was_plain
            && flags == Flags::ALL
            && key.as_index().is_none()
            && !matches!(self.atoms.kind(key), AtomKind::Symbol);
        let new =
            Shape { id: 0, proto, table, len: len as u32 + 1, parent: id, next, unique: false, plain, marked: false };
        let new = self.add_shape(new);
        self.shape_mut(id).next.insert(key, flags, new);
        new
    }

    /// Where objects of a shape keep a property.
    /// Where a dictionary has a name.
    pub fn entry_of(&self, o: Obj, key: Key) -> Option<u32> {
        self.get(o).dictionary.as_ref()?.index.get(&key).copied()
    }

    /// The value there, if the name still is, and it is no accessor. Null
    /// otherwise.
    #[inline]
    pub fn entry_at(&self, o: Obj, key: Key, i: u32) -> *const Value {
        let entry = self.get(o).dictionary.as_ref().and_then(|d| d.entries.get(i as usize));
        match entry {
            Some(Some((k, _, v))) if *k == key && !matches!(v, Value::Accessor(..)) => v,
            _ => std::ptr::null(),
        }
    }

    /// The names of an ordinary object in the order of its slots, if it has
    /// only values that everybody can see.
    pub fn plain_names(&self, o: Obj) -> Option<Vec<Key>> {
        let object = self.get(o);
        if object.shape == NO_SHAPE || !matches!(object.kind, Kind::Ordinary) {
            return None;
        }
        let s = self.shape(object.shape);
        let t = s.table.borrow();
        let keys = &t.keys[..s.len as usize];
        let is_plain = |(k, f): &(Key, Flags)| {
            f.has(Flags::ENUMERABLE) && k.as_index().is_none() && !matches!(self.atoms.kind(*k), AtomKind::Symbol)
        };
        let hides_nothing = object.slots.iter().all(|v| !matches!(v, Value::Accessor(..)));
        (keys.iter().all(is_plain) && hides_nothing).then(|| keys.iter().map(|k| k.0).collect())
    }

    pub fn slot_in_shape(&self, shape: u32, key: Key) -> Option<(usize, Flags)> {
        let s = self.shape(shape);
        let t = s.table.borrow();
        t.find(key, s.len as usize).map(|i| (i, t.keys[i].1))
    }

    pub fn proto(&self, o: Obj) -> Option<Obj> {
        let o = self.get(o);
        match &o.dictionary {
            Some(d) => d.proto,
            None => self.shape(o.shape).proto,
        }
    }

    pub fn set_proto(&mut self, o: Obj, proto: Option<Obj>) {
        if self.proto(o) == proto {
            return;
        }
        // Whoever has its shape gets another one below.
        self.changed(o);
        if let Some(p) = proto {
            self.become_proto(p);
        }
        if let Some(d) = &mut self.get_mut(o).dictionary {
            d.proto = proto;
            return;
        }
        if self.shape(self.get(o).shape).unique {
            return self.renew(o, proto, None);
        }
        let keys = self.shaped_keys(o);
        let mut shape = self.root_shape(proto);
        for (k, f) in keys {
            shape = self.extend(shape, k, f);
        }
        self.get_mut(o).shape = shape;
    }

    fn shaped_keys(&self, o: Obj) -> Vec<(Key, Flags)> {
        let s = self.shape(self.get(o).shape);
        s.table.borrow().keys[..s.len as usize].to_vec()
    }

    /// The object gets a layout of its own, which also keeps it out of caches.
    pub fn make_dictionary(&mut self, o: Obj) {
        if self.get(o).dictionary.is_some() {
            return;
        }
        let proto = self.proto(o);
        let keys = self.shaped_keys(o);
        let object = self.get_mut(o);
        let values = object.slots.take();
        let entries: Vec<_> = keys.into_iter().zip(values).map(|((k, f), v)| Some((k, f, v))).collect();
        let index = entries.iter().flatten().enumerate().map(|(i, e)| (e.0, i as u32)).collect();
        object.dictionary = Some(Box::new(Dictionary { index, entries, proto }));
        object.shape = NO_SHAPE;
        self.changed(o);
    }

    fn changed(&mut self, o: Obj) {
        if self.get(o).is_proto {
            self.next_epoch();
        }
    }

    /// Nothing that was found in prototypes, or not found, counts any more.
    fn next_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.sought.fill(0);
    }

    /// Somebody remembers that an object does not have this itself, for the
    /// rest of the epoch.
    pub fn seek(&mut self, key: Key) {
        if key.as_index().is_some() {
            return; // these always count
        }
        let n = key.number() as usize;
        if n / 64 >= self.sought.len() {
            self.sought.resize((n / 64 + 1).next_power_of_two(), 0);
        }
        self.sought[n / 64] |= 1 << (n % 64);
    }

    fn is_sought(&self, key: Key) -> bool {
        let n = key.number() as usize;
        key.as_index().is_some() || self.sought.get(n / 64).is_some_and(|w| w >> (n % 64) & 1 == 1)
    }

    /// From now on everything that is added here counts as sought.
    pub fn mark_core(&mut self, o: Obj) {
        self.become_proto(o);
        self.get_mut(o).is_core = true;
    }

    // ---- Named properties, without the special cases of arrays and others ----

    pub fn find(&self, o: Obj, key: Key) -> Option<Slot> {
        let object = self.get(o);
        if let Some(d) = &object.dictionary {
            let i = *d.index.get(&key)? as usize;
            return d.entries[i].as_ref().map(|(_, flags, value)| Slot { value: value.clone(), flags: *flags });
        }
        let (i, flags) = self.slot_in_shape(object.shape, key)?;
        Some(Slot { value: object.slots[i].clone(), flags })
    }

    pub fn has(&self, o: Obj, key: Key) -> bool {
        let object = self.get(o);
        match &object.dictionary {
            Some(d) => d.index.contains_key(&key),
            None => self.slot_in_shape(object.shape, key).is_some(),
        }
    }

    /// The same with a value that lies somewhere else and is copied, or taken
    /// from there if `takes` is true.
    ///
    /// # Safety
    /// `from` is a value outside of the heap.
    #[inline(always)]
    pub(crate) unsafe fn add_from(&mut self, o: Obj, shape: u32, from: *const Value, takes: bool) -> bool {
        if !self.is_shape(shape) {
            return false;
        }
        let object = self.get_mut(o);
        if object.is_proto || !object.extensible || object.shape == shape {
            return false;
        }
        object.shape = shape;
        // SAFETY: the caller's promise.
        unsafe { object.slots.push_from(from, takes) };
        self.debt += size_of::<Value>();
        true
    }

    /// Adds a property the way a cached assignment did before.
    pub fn add_cached(&mut self, o: Obj, shape: u32, value: Value) -> bool {
        let object = self.get_mut(o);
        if object.is_proto || !object.extensible || object.shape == shape {
            return false;
        }
        // Nobody may have had it for a while.
        if !self.is_shape(shape) {
            return false;
        }
        let object = self.get_mut(o);
        object.shape = shape;
        object.slots.push(value);
        self.debt += size_of::<Value>();
        true
    }

    /// Changes the value of an existing property. Returns false if there is none.
    pub fn store(&mut self, o: Obj, key: Key, value: Value) -> bool {
        let shape = self.get(o).shape;
        if shape != NO_SHAPE {
            let Some((i, _)) = self.slot_in_shape(shape, key) else { return false };
            self.get_mut(o).slots[i] = value;
            return true;
        }
        let Some(d) = &mut self.get_mut(o).dictionary else { return false };
        let Some(e) = d.index.get(&key).and_then(|i| d.entries[*i as usize].as_mut()) else { return false };
        e.2 = value;
        true
    }

    /// Makes an object without properties equal to another one. Does nothing
    /// and returns false if there is more to it than ordinary properties.
    pub fn copy_all(&mut self, from: Obj, to: Obj) -> bool {
        let (a, b) = (self.get(from), self.get(to));
        let is_new = b.slots.is_empty() && b.extensible && !b.is_proto && matches!(b.kind, Kind::Ordinary);
        if !is_new || a.shape == NO_SHAPE || b.shape == NO_SHAPE || !matches!(a.kind, Kind::Ordinary) {
            return false;
        }
        let (s, t) = (self.shape(a.shape), self.shape(b.shape));
        let is_plain = s.plain && t.plain && s.proto == t.proto;
        if !is_plain || a.slots.iter().any(|v| matches!(v, Value::Accessor(..))) {
            return false;
        }
        if from == to {
            return true;
        }
        let a = std::ptr::from_ref(a);
        let object = self.get_mut(to);
        // SAFETY: another object, and nothing moves it.
        unsafe {
            object.shape = (*a).shape;
            object.slots.copy_all(&(*a).slots);
        }
        self.debt += object.slots.len() * size_of::<Value>();
        true
    }

    /// Creates or replaces a property.
    pub fn put(&mut self, o: Obj, key: Key, value: Value, flags: Flags) {
        let object = self.get(o);
        if object.dictionary.is_none() {
            match self.slot_in_shape(object.shape, key) {
                Some((i, f)) if f == flags => {
                    let was_accessor = matches!(object.slots[i], Value::Accessor(..));
                    if was_accessor || matches!(value, Value::Accessor(..)) {
                        self.changed(o);
                    }
                    self.get_mut(o).slots[i] = value;
                    return;
                }
                Some((i, _)) => {
                    if self.shape(object.shape).unique {
                        let proto = self.proto(o);
                        self.renew(o, proto, Some((i, flags)));
                        self.changed(o);
                        self.get_mut(o).slots[i] = value;
                        return;
                    }
                    // The same names with other flags: a different shape.
                    let (proto, mut keys) = (self.proto(o), self.shaped_keys(o));
                    keys[i].1 = flags;
                    let mut shape = self.root_shape(proto);
                    for (k, f) in keys {
                        shape = self.extend(shape, k, f);
                    }
                    self.changed(o);
                    let object = self.get_mut(o);
                    object.shape = shape;
                    object.slots[i] = value;
                    return;
                }
                None if object.slots.len() < if matches!(object.kind, Kind::Global) { MOST } else { MAX_SHAPED } => {
                    let (old, is_core) = (object.shape, object.is_core);
                    let is_shared = object.is_proto || self.shape(old).unique;
                    // Pages add thousands of methods to their prototypes. That
                    // only matters where somebody remembers not to have found
                    // one, or one further up.
                    if is_core || is_shared && self.is_sought(key) {
                        self.next_epoch();
                    }
                    let shape = self.extend(old, key, flags);
                    self.debt += size_of::<Value>();
                    let object = self.get_mut(o);
                    object.shape = shape;
                    object.slots.push(value);
                    return;
                }
                None => self.make_dictionary(o),
            }
        }
        self.changed(o);
        self.debt += 48;
        let Some(d) = &mut self.get_mut(o).dictionary else { return };
        match d.index.get(&key) {
            Some(i) => d.entries[*i as usize] = Some((key, flags, value)),
            None => {
                d.index.insert(key, d.entries.len() as u32);
                d.entries.push(Some((key, flags, value)));
            }
        }
    }

    pub fn remove(&mut self, o: Obj, key: Key) {
        if !self.has(o, key) {
            return;
        }
        let object = self.get(o);
        if object.is_proto
            && object.dictionary.is_none()
            && let Some((i, _)) = self.slot_in_shape(object.shape, key)
        {
            // Everybody looks for something in there, so it stays in order.
            let (proto, mut t) = (self.proto(o), Table::default());
            let keys = self.shaped_keys(o).into_iter().filter(|(k, _)| *k != key);
            keys.for_each(|(k, f)| t.push(k, f));
            let slots = &mut self.get_mut(o).slots;
            let mut values = slots.take();
            values.remove(i);
            values.into_iter().for_each(|v| slots.push(v));
            self.give_shape(o, proto, t);
            return self.changed(o);
        }
        self.make_dictionary(o);
        self.changed(o);
        let Some(d) = &mut self.get_mut(o).dictionary else { return };
        if let Some(i) = d.index.remove(&key) {
            d.entries[i as usize] = None;
        }
        if d.entries.len() > 32 && d.index.len() * 2 < d.entries.len() {
            d.entries.retain(Option::is_some);
            d.index = d.entries.iter().flatten().enumerate().map(|(i, e)| (e.0, i as u32)).collect();
        }
    }

    /// Lets those properties be seen in lists that `which` picks.
    pub fn list_members(&mut self, o: Obj, which: impl Fn(&Self, Key) -> bool) {
        let flags = |f: Flags| f.set(Flags::ENUMERABLE, true);
        if self.get(o).dictionary.is_some() {
            for (k, f) in self.keys(o) {
                if !f.has(Flags::ENUMERABLE)
                    && which(self, k)
                    && let Some(s) = self.find(o, k)
                {
                    self.put(o, k, s.value, flags(f));
                }
            }
            return;
        }
        let (proto, keys, mut t) = (self.proto(o), self.shaped_keys(o), Table::default());
        if keys.iter().all(|(k, f)| f.has(Flags::ENUMERABLE) || !which(self, *k)) {
            return;
        }
        for (k, f) in keys {
            t.push(k, if which(self, k) { flags(f) } else { f });
        }
        self.give_shape(o, proto, t);
        self.changed(o);
    }

    /// Numbers first, then names, then symbols, as the standard demands.
    pub fn keys(&self, o: Obj) -> Vec<(Key, Flags)> {
        let mut all = match &self.get(o).dictionary {
            Some(d) => d.entries.iter().flatten().map(|e| (e.0, e.1)).collect(),
            None => self.shaped_keys(o),
        };
        all.retain(|(k, _)| self.atoms.kind(*k) != AtomKind::Private);
        let rank = |k: Key| match k.as_index() {
            Some(i) => (0, i),
            None if self.atoms.kind(k) == AtomKind::Symbol => (2, 0),
            // Numbers that are too large for a `Key` of their own.
            None => self.atoms.large_index(k).map_or((1, 0), |i| (0, i)),
        };
        if !all.is_sorted_by_key(|(k, _)| rank(*k)) {
            all.sort_by_key(|(k, _)| rank(*k));
        }
        all
    }

    /// Changes the flags of all own properties, for `Object.freeze` and `seal`.
    pub fn restrict(&mut self, o: Obj, freeze: bool) {
        for (k, f) in self.keys(o) {
            let Some(s) = self.find(o, k) else { continue };
            let mut flags = f.set(Flags::CONFIGURABLE, false);
            if freeze && !matches!(s.value, Value::Accessor(..)) {
                flags = flags.set(Flags::WRITABLE, false);
            }
            self.put(o, k, s.value, flags);
        }
        let object = self.get_mut(o);
        object.extensible = false;
        object.sealed = true;
        object.frozen |= freeze;
    }

    pub fn key(&mut self, name: &str) -> Key {
        self.atoms.key(&Str::new(name))
    }

    // ---- Collecting ----

    /// Roughly how many bytes a page uses.
    pub fn in_use(&self) -> usize {
        self.live + self.grown + self.debt + long_texts()
    }

    pub fn is_due(&self) -> bool {
        self.debt > if always().is_some() { 200 } else { self.soon } || long_texts() > self.texts
    }

    /// The same without looking at long texts.
    #[inline(always)]
    pub fn is_nursery_full(&self) -> bool {
        self.debt > self.soon
    }

    /// Whether looking through new objects is not enough any more.
    pub fn is_full(&self) -> bool {
        self.grown + self.debt > self.limit
            || long_texts() > self.texts
            || always().is_some_and(|n| TURN.fetch_add(1, Ordering::Relaxed).is_multiple_of(n))
    }

    /// Machine code has changed the object or variable at this address, which
    /// was old.
    pub(crate) fn changed_at(&mut self, at: usize) {
        let place = |start: usize, len: usize, size: usize| {
            let i = at.wrapping_sub(start) / size;
            (at >= start && i < len).then_some(i as u32)
        };
        if let Some(i) = self.objects.number_at(at) {
            self.get_mut(Obj(i));
        } else if let Some(i) = place(self.cells.as_ptr() as usize, self.cells.len(), size_of::<Option<Cell>>())
            && let Some(c) = &mut self.cells[i as usize]
            && c.age == Age::Old
        {
            c.age = Age::Changed;
            self.changed_cells.push(i);
        }
    }

    /// Frees new objects that cannot be reached from what `m` already holds.
    /// All others stay, and so do shapes and names.
    pub fn collect_new(&mut self, mut m: Marker) {
        m.objects.append(&mut self.kept);
        let mut seen = m.objects.len() + m.cells.len();
        for i in std::mem::take(&mut self.changed) {
            if let Some(o) = self.objects.get_mut(i) {
                o.age = Age::Old;
                seen += o.slots.len() + o.kind.size() / size_of::<Value>();
                Self::look_into(&self.shapes, o, &mut m);
            }
        }
        for i in std::mem::take(&mut self.changed_cells) {
            if let Some(c) = &mut self.cells[i as usize] {
                c.age = Age::Old;
                seen += 1;
                m.value(&c.value);
            }
        }
        let (mut open, mut open_cells) = std::mem::take(&mut self.open);
        open.open(self.new.iter().map(|i| self.objects.bit(Obj(*i))), self.objects.bits());
        open_cells.open(self.new_cells.iter().copied(), self.cells.len());
        let (mut next, mut next_cells) = (Soon::default(), Soon::default());
        loop {
            if let Some(o) = next.object(&mut m.objects, &mut open, &self.objects) {
                let Some(o) = self.objects.get(o.0) else { continue };
                seen += 1;
                Self::look_into(&self.shapes, o, &mut m);
            } else if let Some(i) = next_cells.cell(&mut m.cells, &mut open_cells, &self.cells) {
                let Some(Some(c)) = self.cells.get(i as usize) else { continue };
                m.value(&c.value);
            } else {
                break;
            }
        }
        // Only what stays counts. Most does not, and looking at how large it
        // was takes as long as freeing it.
        let mut stays = 0;
        // Backwards, so that places are used again in the order they lie.
        for i in self.new.drain(..).rev() {
            let (bit, is_roomy) = (self.objects.bit(Obj(i)), self.objects.is_roomy(i));
            // SAFETY: all new ones have a place, and nobody else refers to them
            // now.
            let place = unsafe { &mut *self.objects.place(i) };
            let Some(o) = place else { continue };
            if !open.close(bit) {
                o.age = Age::Old;
                stays += self.objects.size(i) + o.kind.size() + o.slots.far();
            } else {
                *place = None;
                self.free[usize::from(is_roomy)].push(i);
            }
        }
        for i in self.new_cells.drain(..).rev() {
            let slot = &mut self.cells[i as usize];
            let Some(c) = slot else { continue };
            if !open_cells.close(i) {
                c.age = Age::Old;
                stays += size_of::<Cell>();
            } else {
                *slot = None;
                self.free_cells.push(i);
            }
        }
        self.open = (open, open_cells);
        // With something for the texts, which nobody counts one by one.
        self.grown += stays + stays / 4;
        self.debt = 0;
        // The work has to be worth it.
        self.soon = (seen * 32).clamp(NURSERY, 32 << 20);
    }

    /// Frees an object.
    #[inline(always)]
    fn clear(&mut self, i: u32) {
        self.objects.clear(i);
        self.free[usize::from(self.objects.is_roomy(i))].push(i);
    }

    fn look_into(shapes: &[Option<Shape>], o: &Object, m: &mut Marker) {
        m.values(o.slots.iter());
        o.kind.trace(m);
        match &o.kind {
            // Only full collections find out about these.
            Kind::WeakMap(l) => l.iter().for_each(|(k, v)| {
                m.object(*k);
                m.value(v);
            }),
            Kind::WeakSet(l) => l.iter().for_each(|k| m.object(*k)),
            Kind::WeakRef(r) => r.iter().for_each(|k| m.object(*k)),
            _ => {}
        }
        match &o.dictionary {
            Some(d) => {
                m.objects.extend(d.proto);
                d.entries.iter().flatten().for_each(|(_, _, v)| m.value(v));
            }
            None => m.objects.extend(shapes.get(shape_place(o.shape)).and_then(|s| s.as_ref()?.proto)),
        }
    }

    /// Frees everything that cannot be reached from what `m` already holds.
    /// Returns the worlds that nothing uses.
    pub fn collect(&mut self, mut m: Marker) -> Vec<u32> {
        // Entries of weak maps live only as long as their keys.
        let mut weak: Vec<Obj> = Vec::new();
        self.buffers = 0;
        let mut open = (Open::all(self.objects.bits()), Open::all(self.cells.len()));
        // Nothing is there.
        for i in self.free.iter().flatten() {
            open.0.close(self.objects.bit(Obj(*i)));
        }
        for i in &self.free_cells {
            open.1.close(*i);
        }
        let mut live = 0;
        loop {
            live += self.trace(&mut m, &mut weak, &mut open);
            for w in &weak {
                if let Some(o) = self.objects.get(w.0)
                    && let Kind::WeakMap(map) = &o.kind
                {
                    let alive = |k: &Obj| !open.0.has(self.objects.bit(*k));
                    map.iter().filter(|(k, _)| alive(k)).for_each(|(_, v)| {
                        let new = match v {
                            Value::Obj(v) => !alive(v),
                            Value::Undefined | Value::Null | Value::Bool(_) | Value::Num(_) | Value::Str(_) => false,
                            _ => false,
                        };
                        if new {
                            m.value(v);
                        }
                    });
                }
            }
            if m.objects.is_empty() && m.cells.is_empty() {
                break;
            }
        }
        crate::object::forget_code(&mut m.families, m.generation);
        self.sweep(&weak, open, live);
        m.dormant.into_keys().collect()
    }

    fn trace(&mut self, m: &mut Marker, weak: &mut Vec<Obj>, (open, open_cells): &mut (Open, Open)) -> usize {
        let (mut next, mut next_cells) = (Soon::default(), Soon::default());
        let mut live = 0;
        loop {
            if let Some(o) = next.object(&mut m.objects, open, &self.objects) {
                let size = self.objects.size(o.0);
                let Some(object) = self.objects.get(o.0) else { continue };
                live += size + object.kind.size() + object.slots.far();
                if let Kind::Buffer(b) = &object.kind {
                    self.buffers += b.size();
                }
                m.values(object.slots.iter());
                object.kind.trace(m);
                match &object.kind {
                    Kind::Function(c) => m.world(c.realm()),
                    Kind::Native(n) => m.world(n.realm),
                    Kind::Host(_, id) => m.world(world_of(*id)),
                    _ => {}
                }
                if matches!(object.kind, Kind::Host(..))
                    && let Some(g) = m.group_of.get(&o)
                {
                    m.objects.append(&mut m.groups[*g]);
                }
                if matches!(object.kind, Kind::WeakMap(_) | Kind::WeakSet(_) | Kind::WeakRef(_)) {
                    weak.push(o);
                }
                if let Some(d) = &object.dictionary {
                    m.objects.extend(d.proto);
                    d.entries.iter().flatten().for_each(|(k, _, v)| {
                        self.atoms.mark(*k);
                        m.value(v);
                    });
                    continue;
                }
                m.shapes.push(object.shape);
            } else if let Some(shape) = m.shapes.pop() {
                let mut shape = shape;
                while shape != NO_SHAPE {
                    let Some(Some(s)) = self.shapes.get_mut(shape_place(shape)) else { break };
                    if s.id != shape || std::mem::replace(&mut s.marked, true) {
                        break;
                    }
                    m.objects.extend(s.proto);
                    if s.unique {
                        s.table.borrow().keys.iter().for_each(|(k, _)| self.atoms.mark(*k));
                    }
                    // Parents hold a shorter part of the same names.
                    if let Some((k, _)) = s.table.borrow().keys[..s.len as usize].last() {
                        self.atoms.mark(*k);
                    }
                    shape = s.parent;
                }
            } else if let Some(i) = next_cells.cell(&mut m.cells, open_cells, &self.cells) {
                let Some(Some(cell)) = self.cells.get_mut(i as usize) else { continue };
                m.value(&cell.value);
            } else {
                m.keys.drain(..).for_each(|k| self.atoms.mark(k));
                return live;
            }
        }
    }

    fn sweep(&mut self, weak: &[Obj], (open, open_cells): (Open, Open), live: usize) {
        for w in weak {
            let Some(mut kind) = self.objects.get_mut(w.0).map(|o| std::mem::take(&mut o.kind)) else {
                continue;
            };
            let alive = |k: &Obj| !open.has(self.objects.bit(*k));
            match &mut kind {
                Kind::WeakMap(m) => m.retain(|k, _| alive(k)),
                Kind::WeakSet(s) => s.retain(alive),
                Kind::WeakRef(r) => *r = r.filter(alive),
                _ => {}
            }
            self.get_mut(*w).kind = kind;
        }
        // Looking at all that stays would take longer than all the rest.
        for bit in open.rest(self.objects.bits()) {
            // Numbers without a place are open as well.
            if let Some(i) = self.objects.of_bit(bit) {
                self.clear(i);
            }
        }
        for i in open_cells.rest(self.cells.len()) {
            self.cells[i as usize] = None;
            self.free_cells.push(i);
        }
        for i in self.new.drain(..).chain(self.changed.drain(..)) {
            if let Some(o) = self.objects.get_mut(i) {
                o.age = Age::Old;
            }
        }
        for i in self.new_cells.drain(..).chain(self.changed_cells.drain(..)) {
            if let Some(c) = &mut self.cells[i as usize] {
                c.age = Age::Old;
            }
        }
        for place in &mut self.shapes {
            if let Some(s) = place.take_if(|s| !s.marked) {
                self.alive_shapes[shape_place(s.id)] = NO_SHAPE;
                if s.id >> PLACE_BITS < LAST_USE {
                    self.free_shapes.push(s.id + (1 << PLACE_BITS));
                }
            }
        }
        let all = &self.alive_shapes;
        let alive = |i: u32| all[shape_place(i)] == i;
        self.roots.retain(|_, s| alive(*s));
        for s in self.shapes.iter_mut().flatten() {
            s.marked = false;
            s.next.retain(alive);
            // Names only dead shapes used may be gone.
            let (mut t, len) = (s.table.borrow_mut(), s.len as usize);
            if Rc::strong_count(&s.table) == 1 {
                t.shorten(len);
            }
        }
        self.atoms.sweep();
        // Numbers of names and objects are used again.
        self.generation = self.generation.wrapping_add(1);
        self.kept.clear();
        (self.debt, self.grown, self.soon) = (0, 0, NURSERY);
        self.live = live;
        self.limit = self.limit_now();
        self.live_texts = long_texts();
        self.texts = self.texts_now();
        self.tell();
    }
}

/// Every fifth time.
static TURN: AtomicU32 = AtomicU32::new(0);

/// For tests: everything that can go at any time goes at once. Every so many
/// times, as the variable says, by looking through everything; mistakes often
/// show only with some of these numbers.
fn always() -> Option<u32> {
    static ALWAYS: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let read = || Some(std::env::var("FASTSHARK_GC_ALWAYS").ok()?.parse().unwrap_or(5).max(1));
    *ALWAYS.get_or_init(read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_after_a_long_list_became_short() {
        let mut t = Table::default();
        let key = |i: u32| Key::index(i).expect("small");
        (0..12).for_each(|i| t.push(key(i), Flags::ALL));
        t.shorten(5);
        t.push(key(77), Flags::ALL);
        assert_eq!((t.find(key(77), 6), t.find(key(4), 6), t.find(key(9), 6)), (Some(5), Some(4), None));
    }
}
