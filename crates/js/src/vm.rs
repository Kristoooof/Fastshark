//! Running code.

use crate::SyntaxError;
use crate::ast::FunctionKind;
use crate::bigint::BigInt;
use crate::code::{Capture, Code, Const, Op, Source, Special};
use crate::heap::{Flags, Heap, Marker, NO_SHAPE};
use crate::jit::{Left, seen};
use crate::module::Module;
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{NAMES, Proto, SYMBOLS, k};
use crate::value::HashMap;
use crate::value::{Atoms, CellId, Fun, Key, MAX_STRING, Obj, Str, Value, long_texts};
use std::any::Any;
use std::cell::{Cell, OnceCell};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How a built-in function was called. Arguments stay on the stack.
#[derive(Clone, Copy)]
pub struct Call {
    pub base: usize,
    pub argc: usize,
    pub callee: Obj,
    /// Set when called with `new`.
    pub new_target: Option<Obj>,
}

#[repr(C)]
pub struct Frame {
    pub code: CodeRef,
    pub pc: usize,
    pub base: usize,
    /// All arguments, if the function wants to see them.
    pub args: Option<Box<[Value]>>,
    pub function: Obj,
    pub new_target: Option<Obj>,
    /// The generator or `async` function this frame belongs to.
    pub generator: Option<Obj>,
}

/// A function that is called many times from `Vm::many_calls`.
pub struct Calls {
    f: Value,
    this: Value,
    /// Its code, where it is on the stack, and the number of frames below.
    frame: Option<(CodeRef, usize, usize)>,
    /// If it has no special wishes: the function, its code and the variables
    /// it took along.
    plain: Option<(Obj, CodeRef, *const u32)>,
}

/// A function that is not running at the moment.
pub struct SavedFrame {
    frame: Frame,
    stack: Vec<Value>,
    awaiting: bool,
}

impl Frame {
    /// Adds the frame of a function that was called in the usual way.
    ///
    /// Every field is written where it stays. To make the frame first and then
    /// move it takes longer, because the processor cannot read back at once
    /// what was written in smaller parts.
    #[inline(always)]
    pub(crate) fn push_plain(all: &mut Vec<Frame>, code: CodeRef, function: Obj, base: usize) {
        if all.len() == all.capacity() {
            all.reserve(16);
        }
        // SAFETY: there is room for one more, and it is complete afterwards.
        unsafe {
            let to = all.as_mut_ptr().add(all.len());
            (&raw mut (*to).code).write(code);
            (&raw mut (*to).pc).write(0);
            (&raw mut (*to).base).write(base);
            (&raw mut (*to).args).write(None);
            (&raw mut (*to).function).write(function);
            (&raw mut (*to).new_target).write(None);
            (&raw mut (*to).generator).write(None);
            all.set_len(all.len() + 1);
        }
    }

    /// Whether nothing is left to do here but to return what is being called.
    fn only_waits(&self) -> bool {
        use FunctionKind::{Arrow, Method, Normal};
        let code = &self.code.code;
        if !code.strict || self.new_target.is_some() || self.generator.is_some() || self.pc == 0 {
            return false;
        }
        let at = self.pc as u32 - 1;
        if !matches!(code.kind, Normal | Arrow | Method) || code.handlers.iter().any(|h| (h.start..h.end).contains(&at))
        {
            return false;
        }
        let mut pc = self.pc;
        // Not forever, should jumps ever lead in a circle.
        for _ in 0..64 {
            match code.ops.get(pc) {
                Some(Op::Jump(t)) => pc = *t as usize,
                // Something under the result that is not needed any more.
                Some(Op::Nip) => pc += 1,
                Some(Op::Return) => return true,
                _ => return false,
            }
        }
        false
    }

    /// Machine code only fills in what is not zero.
    pub(crate) fn is_plain_when_zero() -> bool {
        let args: Option<Box<[Value]>> = None;
        let zero = crate::jit::words::<Option<Box<[Value]>>, 2>(&args)[0] == 0;
        let (Some(a), Some(b)) = (crate::value::Obj::none_word(), Some(0)) else { return false };
        zero && a == b
    }

    fn trace(&self, m: &mut Marker) {
        m.object(self.function);
        self.new_target.iter().chain(&self.generator).for_each(|o| m.object(*o));
        self.args.iter().for_each(|a| m.values(a.iter()));
        trace_linked(&self.code, m);
    }
}

impl SavedFrame {
    pub fn trace(&self, m: &mut Marker) {
        self.frame.trace(m);
        m.values(&self.stack);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Yield,
    Await,
    Done,
    /// Like `Yield`, with an object that has the value.
    Result,
    /// A module that can run now.
    Ready,
}

pub enum Job {
    Reaction(Reaction, Value, bool),
    /// Adopts the state of another promise-like object.
    Adopt {
        promise: Obj,
        thenable: Value,
        then: Value,
    },
    Call(Value, Vec<Value>),
}

/// Gets the address, the module that asks, and the promise to settle.
pub type Importer = fn(&mut Vm, String, Option<u32>, Obj);

#[derive(Clone, Copy, Default)]
struct Maker {
    f: Obj,
    shape: u32,
    slot: u32,
    proto: Obj,
    root: u32,
    generation: u32,
    /// The object made before shows how much room the next one needs.
    last: Obj,
}

const OWNED: usize = 256;
const MAKERS: usize = 32;

pub struct Limits {
    /// Calls nested in each other.
    pub frames: usize,
    pub stack: usize,
    /// Calls through built-in functions, which use the real stack.
    pub native: usize,
    /// Longest time without a pause.
    pub time: Duration,
    /// Bytes, roughly.
    pub memory: usize,
    /// Functions of this length are compiled when they are called.
    pub lazy_from: u32,
    /// Bytes of the thread's stack that scripts may use.
    pub thread_stack: usize,
    /// Machine code is made after so many calls or rounds of loops. Notes
    /// begin after a tenth of that.
    pub hot: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            frames: 10_000,
            stack: 1 << 18,
            native: 600,
            time: Duration::from_secs(60),
            memory: 2 << 30,
            lazy_from: crate::parser::LAZY_FROM,
            thread_stack: 1 << 20,
            hot: std::env::var("FASTSHARK_JIT_HOT").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000),
        }
    }
}

/// See `Vm::guard`.
pub type Guard = fn(&mut Vm, Option<&str>) -> Result<(), String>;

pub struct Vm {
    pub heap: Heap,
    pub stack: Vec<Value>,
    pub frames: Vec<Frame>,
    pub(crate) pc: usize,
    pub(crate) base: usize,
    /// Shapes of new objects, with the prototype each is for.
    pub(crate) roots: [(Obj, u32); Proto::Count as usize],
    /// How new regular expressions look: without anything, and complete.
    pub(crate) regexp_shape: (u32, u32),
    makers: [Maker; MAKERS],
    /// Shapes of `arguments` in sloppy and in strict functions, and the
    /// generation they belong to.
    pub(crate) argument_shapes: [(u32, u32); 2],
    /// The shape of what iterators give, and the one that it began with.
    pub(crate) step_shape: (u32, u32),
    /// The same for what searching with a regular expression gives.
    pub(crate) match_shape: (u32, u32),
    pub(crate) places: Box<[crate::props::Place]>,
    /// Machine code that is out of date, but may still be running further up.
    pub(crate) retired: Vec<Rc<crate::jit::Machine>>,
    /// Built-in functions that machine code knows.
    pub(crate) known: HashMap<Obj, crate::jit::Known>,
    /// Rounds of loops that machine code may run before it asks.
    pub(crate) budget: i32,
    /// Why machine code stopped.
    pub(crate) machine_error: Option<Value>,
    /// What a function returned to machine code, or from it.
    pub(crate) result: ManuallyDrop<Value>,
    /// The stack of the thread must not get below this address.
    floor: usize,
    /// Calls that find room without growing anything, and the bytes of the
    /// stack that may be used.
    frame_limit: usize,
    stack_limit: usize,
    /// Objects that only a built-in function knows about.
    pub(crate) temps: Vec<Value>,
    /// Built-in functions running right now, since the last script.
    pub(crate) native_depth: usize,
    /// Scripts called by built-in functions called by scripts…
    pub(crate) nested: usize,
    pub(crate) wasm: Option<Box<crate::wasm::run::State>>,
    pub protos: Vec<Obj>,
    pub global: Obj,
    pub lexicals: HashMap<Key, (CellId, bool)>,
    pub jobs: VecDeque<Job>,
    pub(crate) in_jobs: bool,
    pub stopped: Stop,
    pub symbols: HashMap<Str, Key>,
    /// Symbols of the embedding program that all worlds have in common.
    pub(crate) common: HashMap<Box<str>, Key>,
    pub modules: Vec<Module>,
    /// The module that has just been prepared.
    pub(crate) ready: Option<Obj>,
    /// How many modules ever had to wait.
    pub(crate) waiting_modules: u64,
    /// Values the embedding program holds on to.
    pub held: Vec<Option<Value>>,
    /// Loads a module for `import()`: gets the address and the promise.
    pub importer: Option<Importer>,
    /// Hears about every promise that fails without anybody listening.
    pub rejected: Vec<Obj>,
    pub limits: Limits,
    /// Where the functions of the embedding program are from.
    pub platform: Option<Arc<Source>>,
    /// Some properties never change but have to look like getters. Reading them
    /// stays as fast as it can be; the getters are in an object of this name.
    pub faces: Option<Key>,
    /// Whether an object really is what its prototypes say, for some of them.
    pub is_real: Option<fn(&Vm, Obj, Obj) -> bool>,
    /// Shapes of objects that come from the home of a built-in function.
    owned: Box<[(u32, u32); OWNED]>,
    /// Where objects that stand for the text of a script keep it, for `eval`.
    pub code_like: Option<Key>,
    pub(crate) deadline: Option<Instant>,
    pub(crate) ticks: u32,
    pub(crate) quick: crate::quick::Quick,
    /// The time is up; nothing may catch the error.
    pub terminated: bool,
    /// Data of the embedding program for the world in use.
    pub host: Option<Box<dyn Any>>,
    /// Tells what the embedding program holds on to, before collecting.
    /// Once for every world with data.
    pub trace_host: Option<fn(&Vm, u32, &mut Marker)>,
    /// Runs after collecting, with objects gone that nobody used.
    pub collected: Option<fn(&mut Vm)>,
    pub random: u64,
    /// The built-in `next` of arrays, which loops need not really call.
    pub array_next: Option<Obj>,
    pub array_values: Option<Obj>,
    /// The object behind `document.all`, which itself is a special number.
    pub all: Option<Obj>,
    /// Which of `realms` is in use. Its own place there is empty meanwhile.
    pub(crate) realm: u32,
    pub(crate) realms: Vec<Realm>,
    /// The empty text of symbols without a description.
    pub(crate) nameless: Str,
    /// The getter behind `Array[Symbol.species]`.
    pub(crate) array_species: Value,
    /// The function behind `Array.fromAsync`, once somebody has called it.
    pub(crate) from_async: Option<Obj>,
    /// `Array.prototype` or `Object.prototype` has elements: then missing ones
    /// of a list may exist after all.
    pub(crate) indexed_protos: bool,
    /// What `typeof` gives, see `TYPES`.
    type_names: Vec<Str>,
    /// A prototype that adds nothing to loops over names, with the epoch, the
    /// generation and the number of properties up from there.
    pub(crate) quiet: Option<(Obj, u32, u32, usize)>,
    /// The built-in `eval`.
    pub(crate) eval: Option<Obj>,
    /// Objects that stand for symbols in weak collections.
    pub(crate) symbol_objects: HashMap<Key, Obj>,
    /// Unfinished calls of `Atomics.waitAsync`.
    pub(crate) waits: Vec<crate::typed::AsyncWait>,
    /// Whether `Atomics.wait` may stop the thread.
    pub may_block: bool,
    /// Always throws. Strict functions have it in place of `arguments.callee`.
    pub refuses: Option<Obj>,
    pub(crate) temporal: Option<Obj>,
    pub(crate) plain: crate::iterate::Plain,
    /// Worlds that wait for a call into another one to return.
    entered: Vec<u32>,
    pub regexes: crate::regex::Cache,
    /// What `RegExp.prototype` has at first, to notice changes.
    pub(crate) regexp_parts: crate::builtins::regexp::Parts,
    /// Text and groups of the last match, for `RegExp.$1` and the like.
    pub(crate) last_match: (Str, Vec<Option<usize>>),
    /// The text that was searched last, and its characters.
    pub searched: Option<(Str, Rc<Vec<u16>>)>,
    /// Lists being turned into text, to notice those that contain themselves.
    pub joining: Vec<Obj>,
    /// Minutes that local time is ahead at a moment in seconds since 1970.
    pub time_zone: fn(i64) -> i32,
    /// Its name, such as `Europe/Budapest`.
    pub zone: String,
    /// The language of the user, such as `hu-HU`.
    pub language: String,
    /// Whose property is being read, for objects of the embedding program
    /// that others inherit from.
    pub receiver: Value,
    /// Asked before text becomes code, or bytes do. It says why they may not.
    pub guard: Option<Guard>,
    /// Set from outside to stop whatever is running.
    pub interrupt: Option<Arc<AtomicBool>>,
}

/// What every page or frame of it has for itself: the global object and all
/// built-in objects. The one in use lies open in the `Vm`.
#[derive(Default)]
pub(crate) struct Realm {
    pub(crate) protos: Vec<Obj>,
    global: Option<Obj>,
    lexicals: HashMap<Key, (CellId, bool)>,
    known: HashMap<Obj, crate::jit::Known>,
    array_next: Option<Obj>,
    array_values: Option<Obj>,
    eval: Option<Obj>,
    refuses: Option<Obj>,
    pub(crate) temporal: Option<Obj>,
    from_async: Option<Obj>,
    array_species: Value,
    plain: crate::iterate::Plain,
    regexp_parts: crate::builtins::regexp::Parts,
    /// See `Vm::host`.
    host: Option<Box<dyn Any>>,
    state: State,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Open,
    /// It ends when nothing uses it any more, see `Vm::close_realm`.
    Closed,
    /// The place is free.
    Gone,
}

impl Realm {
    fn trace(&self, m: &mut Marker) {
        self.protos.iter().chain(self.known.keys()).for_each(|o| m.object(*o));
        [self.global, self.array_next, self.array_values, self.eval, self.from_async, self.refuses, self.temporal]
            .iter()
            .flatten()
            .for_each(|o| m.object(*o));
        self.lexicals.values().for_each(|(c, _)| m.cell(*c));
        m.value(&self.array_species);
    }
}

/// The prototypes, and the global object.
fn new_world(heap: &mut Heap) -> (Vec<Obj>, Obj) {
    let object = heap.alloc(None, Kind::Ordinary);
    let mut protos = vec![object];
    for i in 1..Proto::Count as usize {
        let kind = if i == Proto::Array as usize { Kind::Array(Vec::new()) } else { Kind::Ordinary };
        protos.push(heap.alloc(Some(object), kind));
    }
    let global = heap.alloc(Some(object), Kind::Global);
    protos.iter().for_each(|p| heap.make_unique(*p));
    protos.iter().for_each(|p| heap.mark_core(*p));
    heap.make_unique(global);
    (protos, global)
}

impl Vm {
    pub fn new() -> Vm {
        let mut heap = Heap::new(Atoms::new(NAMES, SYMBOLS));
        let (protos, global) = new_world(&mut heap);
        let seed =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        let mut vm = Vm {
            heap,
            stack: Vec::with_capacity(1024),
            frames: Vec::new(),
            pc: 0,
            base: 0,
            roots: [(Obj(u32::MAX), 0); Proto::Count as usize],
            regexp_shape: (NO_SHAPE, NO_SHAPE),
            makers: [Maker::default(); MAKERS],
            argument_shapes: [(0, NO_SHAPE); 2],
            step_shape: (NO_SHAPE, NO_SHAPE),
            match_shape: (0, NO_SHAPE),
            places: vec![crate::props::Place::EMPTY; crate::props::PLACES].into(),
            retired: Vec::new(),
            known: HashMap::default(),
            budget: 0,
            machine_error: None,
            result: ManuallyDrop::new(Value::Undefined),
            floor: 0,
            frame_limit: 0,
            stack_limit: 0,
            temps: Vec::new(),
            native_depth: 0,
            wasm: None,
            nested: 0,
            protos,
            global,
            lexicals: HashMap::default(),
            jobs: VecDeque::new(),
            in_jobs: false,
            stopped: Stop::Done,
            symbols: HashMap::default(),
            common: HashMap::default(),
            modules: Vec::new(),
            waiting_modules: 0,
            ready: None,
            held: Vec::new(),
            importer: None,
            rejected: Vec::new(),
            limits: Limits::default(),
            faces: None,
            is_real: None,
            owned: Box::new([(u32::MAX, u32::MAX); OWNED]),
            code_like: None,
            platform: None,
            deadline: None,
            ticks: 0,
            quick: Default::default(),
            terminated: false,
            host: None,
            trace_host: None,
            collected: None,
            random: seed | 1,
            array_next: None,
            array_values: None,
            eval: None,
            array_species: Value::Undefined,
            nameless: Str::latin(Vec::new()),
            all: None,
            realm: 0,
            realms: vec![Realm::default()],
            from_async: None,
            indexed_protos: false,
            type_names: Vec::new(),
            quiet: None,
            waits: Vec::new(),
            symbol_objects: HashMap::default(),
            may_block: true,
            refuses: None,
            temporal: None,
            plain: Default::default(),
            entered: Vec::new(),
            regexes: Default::default(),
            regexp_parts: Default::default(),
            last_match: Default::default(),
            searched: None,
            joining: Vec::new(),
            time_zone: |_| 0,
            zone: "UTC".into(),
            language: "en-US".into(),
            receiver: Value::Undefined,
            guard: None,
            interrupt: None,
        };
        crate::builtins::install(&mut vm);
        vm
    }

    /// Makes another world with its own global object and built-in objects, as
    /// a frame of a page has.
    pub fn new_realm(&mut self) -> u32 {
        let (protos, global) = new_world(&mut self.heap);
        let realm = Realm { protos, global: Some(global), ..Default::default() };
        let new = match self.realms.iter().position(|r| r.state == State::Gone) {
            Some(i) => {
                self.realms[i] = realm;
                i as u32
            }
            None => {
                self.realms.push(realm);
                self.realms.len() as u32 - 1
            }
        };
        self.in_realm(new, crate::builtins::install);
        new
    }

    /// The symbol with this name that all worlds have in common. Scripts cannot
    /// ask for it by name.
    pub fn shared_symbol(&mut self, name: &str) -> Key {
        if let Some(k) = self.common.get(name) {
            return *k;
        }
        let k = self.heap.atoms.symbol(Str::new(name));
        self.common.insert(name.into(), k);
        k
    }

    /// The world in use. Numbers of worlds that are gone are given out again.
    pub fn realm(&self) -> u32 {
        self.realm
    }

    /// How many other worlds there are or were.
    pub fn realms(&self) -> u32 {
        self.realms.len() as u32
    }

    /// Nothing begins there any more. It stays until nobody uses anything of
    /// it.
    pub fn close_realm(&mut self, realm: u32) {
        if let Some(r) = self.realms.get_mut(realm as usize)
            && r.state == State::Open
        {
            r.state = State::Closed;
        }
    }

    pub fn is_closed(&self, realm: u32) -> bool {
        self.realms.get(realm as usize).is_none_or(|r| r.state != State::Open)
    }

    /// The data of the embedding program for a world.
    pub fn host_of(&self, realm: u32) -> Option<&dyn Any> {
        if realm == self.realm { self.host.as_deref() } else { self.realms.get(realm as usize)?.host.as_deref() }
    }

    pub fn host_of_mut(&mut self, realm: u32) -> Option<&mut (dyn Any + 'static)> {
        if realm == self.realm {
            self.host.as_deref_mut()
        } else {
            self.realms.get_mut(realm as usize)?.host.as_deref_mut()
        }
    }

    pub fn global_of(&self, realm: u32) -> Option<Obj> {
        if realm == self.realm { Some(self.global) } else { self.realms.get(realm as usize)?.global }
    }

    /// Makes `o` the global object of a world that has not run anything yet.
    /// Whoever has it finds the new world there from now on. A world that had
    /// it before gets the other one.
    pub fn move_into(&mut self, realm: u32, o: Obj) {
        if let Some(new) = self.global_of(realm) {
            self.replace(o, new);
        }
    }

    /// The world of the function that called the one that runs now.
    pub fn caller(&self) -> u32 {
        self.frames.iter().nth_back(1).map_or(self.realm, |f| f.code.realm)
    }

    /// Whoever has `o` finds `new` there from now on, and the other way round.
    pub fn replace(&mut self, o: Obj, new: Obj) {
        if o == new {
            return;
        }
        self.heap.exchange(new, o);
        // Both know themselves.
        let key = self.heap.key("globalThis");
        for g in [new, o] {
            if matches!(self.heap.kind(g), Kind::Global) {
                self.heap.put(g, key, Value::Obj(g), Flags::HIDDEN);
            }
        }
        for r in 0..self.realms() {
            let place = if r == self.realm { Some(&mut self.global) } else { self.realms[r as usize].global.as_mut() };
            if let Some(g) = place {
                *g = if *g == o {
                    new
                } else if *g == new {
                    o
                } else {
                    *g
                };
            }
        }
    }

    /// Runs `f` in the world that an object of the embedding program is from.
    #[inline]
    pub fn at_home<X>(&mut self, o: Obj, f: impl FnOnce(&mut Vm) -> X) -> X {
        match self.heap.kind(o) {
            Kind::Host(_, id) if crate::heap::world_of(*id) != self.realm => {
                let home = crate::heap::world_of(*id);
                self.in_realm(home, f)
            }
            _ => f(self),
        }
    }

    /// Whether the object is one of the embedding program in another world.
    #[inline]
    pub(crate) fn is_abroad(&self, o: Obj) -> bool {
        self.realms.len() > 1
            && matches!(self.heap.kind(o), Kind::Host(_, id) if crate::heap::world_of(*id) != self.realm)
    }

    /// If a built-in function on the stack is about an object of another world,
    /// which one that is.
    #[cold]
    pub(crate) fn abroad(&self, at: usize, argc: usize) -> Option<u32> {
        let host = |v: &Value| match self.heap.kind(v.as_obj()?) {
            Kind::Host(_, id) => Some(crate::heap::world_of(*id)),
            _ => None,
        };
        let first = host(&self.stack[at + 1]);
        let r = first.or_else(|| if argc > 0 { host(&self.stack[at + 2]) } else { None })?;
        (r != self.realm && (r as usize) < self.realms.len()).then_some(r)
    }

    /// Pages take functions like `replaceState` out of an empty frame and call
    /// them for their own `history`. What counts then is the object, so the
    /// same function of its world has to run.
    #[cold]
    fn counterpart(&mut self, f: Obj, at: usize) -> Option<Obj> {
        let code = |vm: &Vm, f: Obj| match vm.heap.kind(f) {
            Kind::Function(c) => Some((c.code.code.clone(), c.code.realm)),
            _ => None,
        };
        let (wanted, realm) = code(self, f)?;
        if !Arc::ptr_eq(&wanted.source, self.platform.as_ref()?) {
            return None;
        }
        let name = self.name_of(f);
        let name = String::from_utf16_lossy(&name.to_units());
        let name = name.strip_prefix("get ").or_else(|| name.strip_prefix("set ")).unwrap_or(&name);
        let key = self.heap.key(name);
        let mut next = self.stack[at + 1].as_obj();
        for _ in 0..20 {
            let o = next?;
            let found = match self.heap.find(o, key).map(|s| s.value) {
                Some(Value::Obj(g)) => [Some(g), None],
                Some(Value::Accessor(g, s)) => [g, s].map(|f| f.map(Fun::obj)),
                _ => [None; 2],
            };
            for g in found.into_iter().flatten() {
                if code(self, g).is_some_and(|c| Arc::ptr_eq(&c.0, &wanted) && c.1 != realm) {
                    return Some(g);
                }
            }
            next = self.heap.proto(o);
        }
        None
    }

    /// Runs `f` in another world.
    pub fn in_realm<X>(&mut self, realm: u32, f: impl FnOnce(&mut Vm) -> X) -> X {
        let old = self.realm;
        self.entered.push(old);
        self.enter_realm(realm);
        let r = f(self);
        self.enter_realm(old);
        self.entered.pop();
        r
    }

    fn enter_realm(&mut self, realm: u32) {
        if realm == self.realm {
            return;
        }
        for i in [self.realm, realm] {
            let r = &mut self.realms[i as usize];
            std::mem::swap(&mut self.protos, &mut r.protos);
            let global = r.global.replace(self.global);
            self.global = global.unwrap_or(self.global);
            std::mem::swap(&mut self.lexicals, &mut r.lexicals);
            std::mem::swap(&mut self.known, &mut r.known);
            std::mem::swap(&mut self.array_next, &mut r.array_next);
            std::mem::swap(&mut self.array_values, &mut r.array_values);
            std::mem::swap(&mut self.eval, &mut r.eval);
            std::mem::swap(&mut self.refuses, &mut r.refuses);
            std::mem::swap(&mut self.temporal, &mut r.temporal);
            std::mem::swap(&mut self.from_async, &mut r.from_async);
            std::mem::swap(&mut self.array_species, &mut r.array_species);
            std::mem::swap(&mut self.plain, &mut r.plain);
            std::mem::swap(&mut self.regexp_parts, &mut r.regexp_parts);
            std::mem::swap(&mut self.host, &mut r.host);
        }
        // It lies open now.
        self.realms[realm as usize].global = None;
        self.realm = realm;
    }

    /// The object that `v` is, which may be `document.all`.
    pub(crate) fn object_behind(&mut self, v: &Value) -> Option<Obj> {
        if v.is_all() { Some(self.all_object()) } else { v.as_obj() }
    }

    /// The object behind `document.all`.
    pub(crate) fn all_object(&mut self) -> Obj {
        if let Some(o) = self.all {
            return o;
        }
        let o = self.plain_object();
        self.all = Some(o);
        o
    }

    /// The world a function belongs to (`GetFunctionRealm`).
    pub(crate) fn function_realm(&mut self, mut f: Obj) -> Res<u32> {
        loop {
            f = match self.heap.kind(f) {
                Kind::Function(c) => return Ok(c.code.realm),
                Kind::Native(n) => return Ok(n.realm),
                Kind::Bound(b) => b.target,
                Kind::Proxy(Some((target, _)), _) => *target,
                Kind::Proxy(None, _) => return Err(self.type_error("the proxy has been revoked")),
                _ => return Ok(self.realm),
            };
        }
    }

    /// Calls a function of another world, which is on the stack.
    #[cold]
    fn call_abroad(&mut self, realm: u32, argc: usize, new_target: Option<Obj>) -> Res<Option<Value>> {
        let at = self.stack.len() - argc - 2;
        if self.nested > self.limits.native || !self.has_depth() {
            self.stack.truncate(at);
            return Err(self.too_deep());
        }
        self.nested += 1;
        let r = self.in_realm(realm, |vm| vm.call_on_stack(argc, new_target));
        self.nested -= 1;
        r.map(Some)
    }

    pub(crate) const PC: usize = std::mem::offset_of!(Vm, pc);
    pub(crate) const BUDGET: usize = std::mem::offset_of!(Vm, budget);
    pub(crate) const FLOOR: usize = std::mem::offset_of!(Vm, floor);
    pub(crate) const BASE: usize = std::mem::offset_of!(Vm, base);
    pub(crate) const FRAME_LIMIT: usize = std::mem::offset_of!(Vm, frame_limit);
    pub(crate) const STACK_LIMIT: usize = std::mem::offset_of!(Vm, stack_limit);
    pub(crate) const RESULT: usize = std::mem::offset_of!(Vm, result);

    pub(crate) fn pc(&self) -> usize {
        self.pc
    }

    pub(crate) fn set_pc(&mut self, pc: usize) {
        self.pc = pc;
    }

    /// Closes the iterator on top, as `Op::IterClose`.
    pub(crate) fn machine_close(&mut self, pc: usize) -> Res<()> {
        self.pc = pc + 1;
        let (next, i) = (self.pop(), self.pop());
        if !next.is_undefined() {
            self.scoped(std::slice::from_ref(&i), |vm| vm.close_pair(&i, &next))?;
        }
        Ok(())
    }

    pub(crate) fn base(&self) -> usize {
        self.base
    }

    /// Whether so many bytes more fit on the stack, and a frame.
    #[inline]
    pub(crate) fn has_stack(&self, bytes: usize) -> bool {
        self.stack.len() * size_of::<Value>() + bytes <= self.stack_limit && self.frames.len() < self.frame_limit
    }

    /// Whether three quarters of the stack are full.
    fn is_crowded(&self) -> bool {
        self.stack.len() >= self.limits.stack / 4 * 3
    }

    /// Machine code may put so many values on the stack.
    pub(crate) fn make_room(&mut self, n: usize) {
        if self.stack.capacity() - self.stack.len() < n {
            // Much at once, so that direct calls find room as well.
            self.stack.reserve(n.max(self.stack.len()).max(4096));
        }
        if self.frames.capacity() - self.frames.len() < 2 {
            self.frames.reserve(self.frames.len().max(64));
        }
        self.stack_limit = self.stack.capacity().min(self.limits.stack / 4 * 3) * size_of::<Value>();
        self.frame_limit = self.frames.capacity().min(self.limits.frames / 4 * 3);
    }

    /// Where the running function finds the variables of outer ones.
    pub(crate) fn captures_ptr(&self) -> *const u32 {
        match self.frames.last().map(|f| self.heap.kind(f.function)) {
            Some(Kind::Function(c)) => c.upper(),
            _ => std::ptr::null(),
        }
    }

    pub(crate) fn stack_floor(&self) -> usize {
        self.floor
    }

    /// Whether the thread has room for more calls inside of each other.
    fn has_depth(&self) -> bool {
        let here = 0u8;
        std::ptr::from_ref(&here) as usize > self.floor
    }

    /// Does the instruction at `pc` for machine code.
    pub(crate) fn one_step(&mut self, pc: usize) -> Res<()> {
        self.pc = pc;
        self.execute::<true>(0).map(drop)
    }

    /// A call from machine code. Returns whether it was done; otherwise the
    /// interpreter has to do it.
    pub(crate) fn machine_call(&mut self, pc: usize, argc: usize, is_new: bool) -> Res<bool> {
        self.pc = pc;
        // Later on only the interpreter can make room, see `drop_waiting`.
        if !self.has_depth() || self.frames.len() >= self.limits.frames / 4 * 3 || self.is_crowded() {
            return Ok(false);
        }
        self.pc = pc + 1;
        if !is_new && let Some(v) = self.call_waiting(pc, argc) {
            self.push(v?);
            return Ok(true);
        }
        let mut argc = argc;
        let mut noted = false;
        if !is_new
            && let Value::Obj(f) = self.stack[self.stack.len() - argc - 2]
            && matches!(self.heap.kind(f), Kind::Native(_))
        {
            noted = true;
            if let Some(l) = self.frames.last().map(|f| f.code)
                && l.heat.note_call(pc, f, &self.heap)
            {
                self.heap.keep(f);
            }
            argc = self.straighten(argc)?;
        }
        let at = self.stack.len() - argc - 2 + usize::from(is_new);
        if let Value::Obj(f) = self.stack[at]
            && let Kind::Function(c) = self.heap.kind(f)
            && let Some(l) = c.code.linked.get()
            && l.realm == self.realm
            && l.heat.is_ready()
            && if is_new { l.makes } else { l.simple }
        {
            let linked = CodeRef::of(l);
            let caller = self.frames.last().map(|f| f.code);
            if let Some(l) = caller.filter(|_| !noted)
                && l.heat.note_call(pc, f, &self.heap)
            {
                self.heap.keep(f);
            }
            let v = if is_new {
                self.stack.insert(at + 1, Value::Empty);
                self.quick_new(f, linked, at, argc, f)?
            } else {
                self.quick_call(f, linked, at, argc, None)?
            };
            if let Some(l) = caller {
                l.heat.note(pc, seen::of(&v));
            }
            self.push(v);
            return Ok(true);
        }
        let f = self.stack[at].clone();
        if let (Value::Obj(o), Some(l), false) = (&f, self.frames.last().map(|f| f.code), noted)
            && l.heat.note_call(pc, *o, &self.heap)
        {
            self.heap.keep(*o);
        }
        let ok = if is_new { self.is_constructor(&f) } else { self.is_callable(&f) };
        if !ok {
            let linked = self.frames.last().map(|f| f.code);
            let Some(linked) = linked else { return Ok(false) };
            if is_new {
                let what = self.callee_name(&linked, &f);
                return Err(self.type_error(&format!("{what} is not a constructor")));
            }
            return Err(self.not_callable(&linked, at));
        }
        if is_new {
            self.stack.insert(at + 1, Value::Empty);
        }
        let stop = self.frames.len();
        let v = match self.begin_call(argc, if is_new { f.as_obj() } else { None })? {
            Some(v) => v,
            None => self.run(stop)?,
        };
        if let Some(f) = self.frames.last() {
            f.code.heat.note(pc, crate::jit::seen::of(&v));
        }
        self.push(v);
        Ok(true)
    }

    pub(crate) fn machine_closure(&mut self, i: u32) -> Option<Obj> {
        let linked = self.frames.last()?.code;
        Some(self.make_closure(&linked, i))
    }

    pub(crate) fn machine_add(&mut self, pc: usize) -> Res<()> {
        self.pc = pc + 1;
        let n = self.stack.len();
        let sum = match (&self.stack[n - 2], &self.stack[n - 1]) {
            (Value::Str(a), Value::Str(b)) => {
                let (a, b) = (a.clone(), b.clone());
                Value::Str(self.concat(&a, &b)?)
            }
            (Value::Str(a), Value::Num(b)) if *b as i32 as f64 == *b && a.len() < 20 && a.is_latin() => {
                let mut digits = [0; 20];
                let digits = crate::convert::whole_digits(i64::from(*b as i32), &mut digits);
                let mut out = Vec::with_capacity(a.len() + digits.len());
                if let crate::value::Flat::Latin(a) = a.flat() {
                    out.extend_from_slice(a);
                }
                out.extend_from_slice(digits);
                self.heap.debt += 24 + out.len();
                Value::Str(Str::latin(out))
            }
            (Value::Str(a), Value::Num(b)) => {
                let (a, b) = (a.clone(), self.number_string(*b));
                Value::Str(self.concat(&a, &b)?)
            }
            (Value::Num(a), Value::Str(b)) => {
                let (a, b) = (*a, b.clone());
                let a = self.number_string(a);
                Value::Str(self.concat(&a, &b)?)
            }
            (Value::Num(a), Value::Num(b)) => Value::Num(a + b),
            _ => return self.one_step(pc),
        };
        self.stack.truncate(n - 1);
        self.stack[n - 2] = sum;
        Ok(())
    }

    /// `a += b`, where `a` is a variable and `b` is on top. A text that only
    /// the variable has grows where it is.
    pub(crate) fn machine_add_to(&mut self, pc: usize, slot: usize) -> Res<()> {
        self.pc = pc + 1;
        let b = self.pop();
        let at = self.base + slot;
        if let Value::Str(a) = &mut self.stack[at]
            && a.is_unique()
        {
            let mut digits = [0; 20];
            let done = match &b {
                Value::Str(b) if a.len() + b.len() <= crate::value::MAX_STRING => a.append(b).then_some(b.len()),
                Value::Num(n) if *n as i32 as f64 == *n && a.len() < 1 << 28 => {
                    let digits = crate::convert::whole_digits(i64::from(*n as i32), &mut digits);
                    a.append_latin(digits).then_some(digits.len())
                }
                _ => None,
            };
            if let Some(n) = done {
                self.heap.debt += n;
                return Ok(());
            }
        }
        let a = self.stack[at].clone();
        self.push(a);
        self.push(b);
        self.machine_add(pc)?;
        let sum = self.pop();
        self.stack[at] = sum;
        Ok(())
    }

    /// The object that `new` gives to a function. Remembers what it needs
    /// for that until the next collection.
    pub(crate) fn make_this(&mut self, f: Obj) -> Res<Obj> {
        let object = self.heap.get(f);
        let known = self.makers[f.0 as usize % MAKERS];
        if known.f == f
            && known.shape == object.shape
            && known.generation == self.heap.generation
            && matches!(object.slots[known.slot as usize], Value::Obj(p) if p == known.proto)
        {
            // As much as the last one has needed.
            let room = if self.heap.is_live(known.last) { self.heap.get(known.last).slots.len().min(64) } else { 0 };
            let o = self.heap.alloc_with(known.root, room, || Kind::Ordinary);
            self.makers[f.0 as usize % MAKERS].last = o;
            return Ok(o);
        }
        let proto = self.scoped(&[Value::Obj(f)], |vm| vm.proto_from(f, Proto::Object))?;
        let o = self.heap.alloc(Some(proto), Kind::Ordinary);
        let shape = self.heap.get(f).shape;
        if shape != NO_SHAPE
            && let Some((slot, _)) = self.heap.slot_in_shape(shape, k::PROTOTYPE)
        {
            let (root, generation, slot) = (self.heap.get(o).shape, self.heap.generation, slot as u32);
            self.makers[f.0 as usize % MAKERS] = Maker { f, shape, slot, proto, root, generation, last: o };
        }
        Ok(o)
    }

    /// `f(...list)` from machine code; the list is on top.
    pub(crate) fn machine_spread(&mut self, pc: usize, is_new: bool) -> Res<bool> {
        let args = self.pop();
        let args = self.array_items(&args);
        let argc = args.len();
        self.stack.extend(args);
        if !self.has_depth() {
            self.terminated = true;
        }
        self.machine_call(pc, argc, is_new)
    }

    /// Makes the frame for a function without special wishes. The function,
    /// `this` and the arguments are on the stack from `at` on.
    #[inline]
    fn enter_simple(&mut self, f: Obj, linked: CodeRef, at: usize, argc: usize, new_target: Option<Obj>) -> Res<()> {
        self.tick()?;
        if self.frames.len() >= self.limits.frames || self.stack.len() > self.limits.stack {
            self.stack.truncate(at);
            return Err(self.too_deep());
        }
        if linked.loose {
            match &self.stack[at + 1] {
                Value::Obj(_) => {}
                Value::Undefined | Value::Null => self.stack[at + 1] = Value::Obj(self.global),
                v => {
                    let v = v.clone();
                    self.stack[at + 1] = Value::Obj(self.to_object(&v)?);
                }
            }
        }
        let (base, params, locals) = (at + 2, linked.params as usize, linked.locals as usize);
        let rest = if linked.has_rest { linked.code.rest } else { None };
        let rest = rest.map(|slot| {
            let items = self.stack.get(base + params..).unwrap_or_default().to_vec();
            (slot, self.make_with(Proto::Array, || Kind::Array(items)))
        });
        if argc > params {
            self.stack.truncate(base + params);
        }
        self.stack.reserve(locals);
        while self.stack.len() < base + locals {
            // SAFETY: there is room for them.
            unsafe {
                let n = self.stack.len();
                self.stack.as_mut_ptr().add(n).write(Value::Undefined);
                self.stack.set_len(n + 1);
            }
        }
        if let Some((slot, a)) = rest {
            self.stack[base + slot as usize] = Value::Obj(a);
        }
        if let Some(caller) = self.frames.last_mut() {
            caller.pc = self.pc;
        }
        Frame::push_plain(&mut self.frames, linked, f, base);
        if new_target.is_some()
            && let Some(frame) = self.frames.last_mut()
        {
            frame.new_target = new_target;
        }
        (self.pc, self.base) = (0, base);
        Ok(())
    }

    /// Calls a function that has machine code and no special wishes.
    #[inline]
    /// `new` for a constructor with machine code. It is on the stack at `at`,
    /// then comes room for `this`, then the arguments.
    fn quick_new(&mut self, f: Obj, linked: CodeRef, at: usize, argc: usize, target: Obj) -> Res {
        if linked.code.forwards {
            // Nobody has written this one: it only calls the parent.
            let parent = self.heap.proto(f).map_or(Value::Null, Value::Obj);
            if !self.is_constructor(&parent) {
                return Err(self.type_error("Super constructor is not a constructor"));
            }
            self.stack[at] = parent;
            let this = self.call_super(at, argc, target)?;
            if let Kind::Function(c) = self.heap.kind(f)
                && let Some(init) = c.fields()
            {
                self.scoped(std::slice::from_ref(&this), |vm| vm.call(&Value::Obj(init), this.clone(), &[]))?;
            }
            return Ok(this);
        }
        if linked.code.kind != FunctionKind::DerivedConstructor {
            let this = self.make_this(target)?;
            self.stack[at + 1] = Value::Obj(this);
        }
        self.quick_call(f, linked, at, argc, Some(target))
    }

    /// Calls the constructor of the parent for `super(…)`: it is on the stack
    /// at `at`, as for `quick_new`.
    fn call_super(&mut self, at: usize, argc: usize, target: Obj) -> Res {
        if self.nested > self.limits.native || !self.has_depth() {
            return Err(self.too_deep());
        }
        self.nested += 1;
        let ready = match &self.stack[at] {
            Value::Obj(f) => match self.heap.kind(*f) {
                Kind::Function(c) => c
                    .code
                    .linked
                    .get()
                    .filter(|l| l.makes && l.realm == self.realm && l.heat.is_ready())
                    .map(|l| (*f, CodeRef::of(l))),
                _ => None,
            },
            _ => None,
        };
        let r = match ready {
            Some((f, linked)) => self.quick_new(f, linked, at, argc, target),
            None => self.call_on_stack(argc, Some(target)),
        };
        self.nested -= 1;
        r
    }

    fn quick_call(&mut self, f: Obj, linked: CodeRef, at: usize, argc: usize, new_target: Option<Obj>) -> Res {
        let (pc, old, stop) = (self.pc, self.base, self.frames.len());
        self.enter_simple(f, linked, at, argc, new_target)?;
        match self.run_known(&linked) {
            Left::Done(mut v) => {
                if new_target.is_some() && !matches!(v, Value::Obj(_)) {
                    v = self.stack[at + 1].clone();
                }
                self.stack.truncate(at);
                self.frames.pop();
                (self.pc, self.base) = (pc, old);
                Ok(v)
            }
            Left::Error(e) => {
                self.unwind(e, stop)?;
                self.run(stop)
            }
            Left::Refused | Left::GoOn => self.run(stop),
        }
    }

    // ---- For built-in functions ----

    #[inline]
    pub fn arg(&self, c: Call, i: usize) -> Value {
        if i < c.argc { self.stack[c.base + i].clone() } else { Value::Undefined }
    }

    pub fn args(&self, c: Call) -> &[Value] {
        &self.stack[c.base..c.base + c.argc]
    }

    #[inline]
    pub fn this(&self, c: Call) -> Value {
        self.stack[c.base - 1].clone()
    }

    pub fn proto(&self, p: Proto) -> Obj {
        self.protos[p as usize]
    }

    pub fn new_object(&mut self, p: Proto, kind: Kind) -> Obj {
        if matches!(kind, Kind::Proxy(..) | Kind::Host(..)) {
            let proto = self.proto(p);
            return self.alloc(Some(proto), kind);
        }
        let o = self.make(p, kind);
        self.keep(Value::Obj(o));
        o
    }

    /// An object that the caller puts where the collector sees it.
    pub(crate) fn make(&mut self, p: Proto, kind: Kind) -> Obj {
        self.make_with(p, || kind)
    }

    #[inline(always)]
    pub(crate) fn make_with(&mut self, p: Proto, kind: impl FnOnce() -> Kind) -> Obj {
        self.make_with_room(p, 0, kind)
    }

    /// The same with room for some properties, if that is known already.
    #[inline(always)]
    pub(crate) fn make_with_room(&mut self, p: Proto, room: usize, kind: impl FnOnce() -> Kind) -> Obj {
        let (proto, root) = self.roots[p as usize];
        if proto == self.protos[p as usize] {
            return self.heap.alloc_with(root, room, kind);
        }
        let proto = self.protos[p as usize];
        let o = self.heap.alloc(Some(proto), kind());
        self.roots[p as usize] = (proto, self.heap.get(o).shape);
        o
    }

    pub fn alloc(&mut self, proto: Option<Obj>, kind: Kind) -> Obj {
        let unshared = matches!(kind, Kind::Proxy(..) | Kind::Host(HostClass { get: Some(_), .. }, _));
        let o = self.heap.alloc(proto, kind);
        if unshared {
            self.heap.make_dictionary(o);
        }
        if self.native_depth > 0 {
            self.temps.push(Value::Obj(o));
        }
        o
    }

    /// The last `n` values on the stack.
    #[inline(always)]
    pub(crate) fn take_top(&mut self, n: usize) -> Vec<Value> {
        let at = self.stack.len() - n;
        let mut out: Vec<Value> = Vec::with_capacity(n);
        // SAFETY: there are that many, and there is room for them. One by one,
        // see `Value::copy_to`.
        unsafe {
            self.stack.set_len(at);
            for i in 0..n {
                Value::move_to(self.stack.as_ptr().add(at + i), out.as_mut_ptr().add(i));
            }
            out.set_len(n);
        }
        out
    }

    pub fn new_array(&mut self, items: Vec<Value>) -> Obj {
        self.new_object(Proto::Array, Kind::Array(items))
    }

    pub fn plain_object(&mut self) -> Obj {
        self.new_object(Proto::Object, Kind::Ordinary)
    }

    /// Protects a value until the running built-in function returns.
    #[inline]
    pub fn keep(&mut self, v: Value) -> Value {
        if self.native_depth > 0 && matches!(v, Value::Obj(_) | Value::Accessor(..)) {
            self.temps.push(v.clone());
        }
        v
    }

    /// Runs `f`, during which nothing in `keep` or made by `f` is collected.
    pub fn scoped<X>(&mut self, keep: &[Value], f: impl FnOnce(&mut Vm) -> X) -> X {
        self.native_depth += 1;
        let n = self.temps.len();
        self.temps.extend(keep.iter().filter(|v| matches!(v, Value::Obj(_))).cloned());
        let r = f(self);
        self.temps.truncate(n);
        self.native_depth -= 1;
        r
    }

    /// Whether this is an error, and not only something that looks like one.
    pub fn is_error(&self, o: Obj) -> bool {
        match self.heap.kind(o) {
            Kind::Error => true,
            Kind::Host(c, _) => c.name == "DOMException",
            _ => false,
        }
    }

    pub fn is_callable(&self, v: &Value) -> bool {
        matches!(v, Value::Obj(o) if self.heap.kind(*o).is_callable())
    }

    pub fn is_constructor(&self, v: &Value) -> bool {
        let Value::Obj(o) = v else { return false };
        match self.heap.kind(*o) {
            Kind::Function(c) => {
                use FunctionKind::{Constructor, DerivedConstructor, Normal};
                let c = &c.code.code;
                matches!(c.kind, Normal | Constructor | DerivedConstructor) && !c.is_async && !c.is_generator
            }
            Kind::Native(n) => n.is_constructor,
            Kind::Bound(b) => self.is_constructor(&Value::Obj(b.target)),
            Kind::Proxy(Some((t, _)), true) => self.is_constructor(&Value::Obj(*t)),
            _ => false,
        }
    }

    // ---- Errors ----

    pub fn error(&mut self, p: Proto, message: &str) -> Value {
        let e = self.new_object(p, Kind::Error);
        self.heap.put(e, k::MESSAGE, Value::str(message), Flags::HIDDEN);
        self.add_stack(e);
        Value::Obj(e)
    }

    pub fn add_stack(&mut self, e: Obj) {
        let mut text = self.error_text(e);
        for (i, f) in self.frames.iter().enumerate().rev().take(10) {
            let pc = if i + 1 == self.frames.len() { self.pc } else { f.pc };
            let code = &f.code.code;
            let (line, column) = code.source.place(code.position(pc.saturating_sub(1)));
            let place = format!("{}:{line}:{column}", code.source.name);
            let name = &code.name;
            text += &if name.is_empty() { format!("\n    at {place}") } else { format!("\n    at {name} ({place})") };
        }
        self.heap.put(e, k::STACK, Value::str(&text), Flags::HIDDEN);
    }

    pub fn type_error(&mut self, m: &str) -> Value {
        self.error(Proto::TypeError, m)
    }
    pub fn range_error(&mut self, m: &str) -> Value {
        self.error(Proto::RangeError, m)
    }
    pub fn reference_error(&mut self, m: &str) -> Value {
        self.error(Proto::ReferenceError, m)
    }
    pub fn syntax_error(&mut self, m: &str) -> Value {
        self.error(Proto::SyntaxError, m)
    }

    pub(crate) fn not_syntax(&mut self, e: &SyntaxError, source: &Arc<Source>) -> Value {
        let (line, column) = source.place(e.pos);
        self.syntax_error(&format!("{} ({}:{line}:{column})", e.message, source.name))
    }

    // ---- Scripts ----

    /// Prepares shared code for this page.
    pub fn link(&mut self, code: &Arc<Code>, module: Option<u32>) -> Rc<Unlinked> {
        Rc::new(Unlinked { code: code.clone(), realm: self.realm, module, linked: OnceCell::new() })
    }

    fn linked(&mut self, c: &Rc<Unlinked>) -> CodeRef {
        if let Some(l) = c.linked.get() {
            return CodeRef::of(l);
        }
        let l = self.link_now(&c.code, c.module);
        CodeRef::of(c.linked.get_or_init(|| l))
    }

    fn link_now(&mut self, code: &Arc<Code>, module: Option<u32>) -> Rc<Linked> {
        code.mark_used();
        let code = &code.full();
        let places = code
            .names
            .iter()
            .map(|n| {
                let key = self.heap.key(n);
                self.heap.atoms.pin(key);
                Named { site: Cell::new(Site::EMPTY), key }
            })
            .collect();
        let consts = code.consts.iter().map(|c| match c {
            Const::Num(n) => Value::Num(*n),
            Const::Str(s) => {
                // The same text as key and as value is the same string.
                let s = Str::new(s);
                let key = self.heap.atoms.key(&s);
                self.heap.atoms.pin(key);
                Value::Str(if key.as_index().is_some() { s } else { self.heap.atoms.text(key) })
            }
            Const::Units(u) => Value::Str(Str::from_units(u)),
            Const::BigInt(b) => Value::BigInt(Rc::new(BigInt::parse(b).unwrap_or_default())),
        });
        let prepares =
            !(code.specials.is_empty() && code.boxed.is_empty() && code.mapped.is_empty()) || code.module.is_some();
        let plain = !(code.is_async || code.is_generator || code.wants_arguments);
        let is_short = code.params <= u32::from(u16::MAX);
        let simple =
            plain && is_short && matches!(code.kind, FunctionKind::Normal | FunctionKind::Arrow | FunctionKind::Method);
        Rc::new(Linked {
            ops: code.ops.as_ptr(),
            first: u8::from(!prepares && code.ops.first() == Some(&Op::Prologue)),
            places,
            consts: consts.collect(),
            params: code.params as u16,
            locals: code.locals,
            realm: self.realm,
            count: Cell::new(0),
            next: Cell::new(self.limits.hot / 10),
            plain: (simple || plain && is_short && matches!(code.kind, FunctionKind::Getter | FunctionKind::Setter))
                && code.rest.is_none(),
            simple,
            makes: plain
                && is_short
                && matches!(
                    code.kind,
                    FunctionKind::Normal | FunctionKind::Constructor | FunctionKind::DerivedConstructor
                ),
            loose: !code.strict && code.kind != FunctionKind::Arrow,
            has_rest: code.rest.is_some(),
            sees_args: code.wants_arguments
                && is_short
                && !(code.is_async || code.is_generator || code.rest.is_some())
                && matches!(code.kind, FunctionKind::Normal | FunctionKind::Method),
            prepares,
            strict: code.strict,
            is_warm: Cell::new(false),
            is_ready: Cell::new(false),
            code: code.clone(),
            children: code.children.iter().map(|_| OnceCell::new()).collect(),
            templates: Default::default(),
            regexes: code.regexes.iter().map(|_| OnceCell::new()).collect(),
            module,
            heat: Default::default(),
        })
    }

    pub fn compile(&mut self, source: &Arc<Source>, module: bool) -> Res<Arc<Code>> {
        let compiled = crate::parser::parse_lazily(&source.text(), module, self.limits.lazy_from).and_then(|p| {
            let code = crate::compiler::compile(&p, source.clone());
            if source.len() > crate::pieces::LONG {
                // Taking a big tree apart is work for somebody else.
                let _ = std::thread::Builder::new().stack_size(32 << 20).spawn(move || drop(p));
            }
            code
        });
        compiled.map_err(|e| self.not_syntax(&e, source))
    }

    /// Runs a script and gives the value of its last expression.
    pub fn run_script(&mut self, name: &str, text: &str) -> Res {
        let source = Source::new(name, text);
        let code = self.compile(&source, false)?;
        self.run_code(&code)
    }

    pub fn run_code(&mut self, code: &Arc<Code>) -> Res {
        self.declare_globals(code, false)?;
        let code = self.link(code, None);
        let f = self.closure_from(code);
        let this = Value::Obj(self.global);
        self.call(&Value::Obj(f), this, &[])
    }

    pub fn closure_from(&mut self, code: Rc<Unlinked>) -> Obj {
        let c = Closure::new(code, 0, |_| CellId(0));
        self.function_of(c)
    }

    #[inline(always)]
    pub(crate) fn function_of(&mut self, f: Box<Closure>) -> Obj {
        let c = &f.code.code;
        let p = match (c.is_async, c.is_generator) {
            (false, false) => Proto::Function,
            (true, false) => Proto::AsyncFunction,
            (false, true) => Proto::GeneratorFunction,
            (true, true) => Proto::AsyncGeneratorFunction,
        };
        let f = self.make_with(p, || Kind::Function(f.into()));
        self.heap.get_mut(f).lazy = true;
        self.keep(Value::Obj(f));
        f
    }

    /// Runs `f` with a limit on its time, then everything that waits for
    /// promises. This is how the embedding program starts anything.
    pub fn enter<X>(&mut self, f: impl FnOnce(&mut Vm) -> X) -> X {
        let outermost = self.deadline.is_none();
        if outermost {
            // What the last call returned is safe until now.
            if self.native_depth == 0 {
                self.temps.clear();
            }
            if self.heap.is_due() && self.nested == 0 && self.native_depth == 0 && self.frames.is_empty() {
                self.collect_some();
            }
            if self.frames.is_empty() && self.nested == 0 {
                self.retired.clear();
            }
            self.deadline = Some(Instant::now() + self.limits.time);
            let here = 0u8;
            self.floor = (std::ptr::from_ref(&here) as usize).saturating_sub(self.limits.thread_stack);
            self.terminated = false;
        }
        if !outermost {
            return self.scoped(&[], f);
        }
        self.native_depth += 1;
        let r = f(self);
        self.native_depth -= 1;
        self.run_jobs();
        self.searched = None;
        self.deadline = None;
        r
    }

    /// Time spent waiting for the user or the network does not count.
    pub fn restart_clock(&mut self) {
        if self.deadline.is_some() {
            self.deadline = Some(Instant::now() + self.limits.time);
        }
    }

    /// Keeps a value alive until `release`.
    pub fn hold(&mut self, v: Value) -> usize {
        match self.held.iter().position(Option::is_none) {
            Some(i) => {
                self.held[i] = Some(v);
                i
            }
            None => {
                self.held.push(Some(v));
                self.held.len() - 1
            }
        }
    }

    pub fn release(&mut self, i: usize) {
        if let Some(h) = self.held.get_mut(i) {
            *h = None;
        }
    }

    // ---- Collecting ----

    pub fn collect(&mut self, extra: &[Value]) {
        // Those of other worlds would keep them alive.
        for (r, p) in self.roots.iter_mut().zip(&self.protos) {
            if r.0 != *p {
                *r = (Obj(u32::MAX), 0);
            }
        }
        self.wasm.iter_mut().for_each(|w| w.begin());
        let m = self.marker(extra, false);
        let gone = self.heap.collect(m);
        self.wasm.iter_mut().for_each(|w| w.end());
        let mut hosts = Vec::new();
        for r in gone {
            self.modules.iter_mut().filter(|m| m.realm == r).for_each(|m| m.forget());
            let r = &mut self.realms[r as usize];
            hosts.push(r.host.take());
            *r = Realm { state: State::Gone, ..Realm::default() };
        }
        drop(hosts);
        if let Some(f) = self.collected {
            f(self);
        }
    }

    /// Frees what is easy to find, or everything if that is due.
    pub(crate) fn collect_some(&mut self) {
        if self.heap.is_full() {
            return self.collect(&[]);
        }
        let m = self.marker(&[], true);
        self.heap.collect_new(m);
    }

    /// Everything that is in use from the start.
    fn marker(&mut self, extra: &[Value], only_new: bool) -> Marker {
        let mut m = Marker::default();
        (m.generation, m.only_new) = (self.heap.generation, only_new);
        m.values(&self.stack);
        m.values(&self.temps);
        m.values(extra);
        m.values(self.held.iter().flatten());
        self.wasm.iter().for_each(|w| w.trace(&mut m));
        self.frames.iter().for_each(|f| f.trace(&mut m));
        self.protos.iter().for_each(|o| m.object(*o));
        m.object(self.global);
        self.all.iter().for_each(|o| m.object(*o));
        self.known.keys().for_each(|o| m.object(*o));
        [self.array_next, self.array_values, self.eval, self.from_async, self.refuses, self.temporal]
            .iter()
            .flatten()
            .for_each(|o| m.object(*o));
        if !only_new {
            self.retired.iter().for_each(|r| r.trace(&mut m));
        }
        m.shapes(&self.roots.iter().filter(|r| r.0 != Obj(u32::MAX)).map(|r| r.1).collect::<Vec<u32>>());
        self.lexicals.values().for_each(|(c, _)| m.cell(*c));
        // Those that are closed live only as long as something of theirs does.
        let mut asleep: HashMap<u32, Marker> = HashMap::default();
        for (i, r) in self.realms.iter().enumerate() {
            let i = i as u32;
            let sleeps = r.state == State::Closed && !only_new && i != self.realm && !self.entered.contains(&i);
            if sleeps {
                let mut own = Marker::default();
                (own.generation, own.only_new) = (m.generation, m.only_new);
                r.trace(&mut own);
                asleep.insert(i, own);
            } else {
                r.trace(&mut m);
            }
        }
        self.symbols.values().chain(self.common.values()).for_each(|s| m.key(*s));
        self.rejected.iter().for_each(|o| m.object(*o));
        for j in &self.jobs {
            match j {
                Job::Reaction(r, v, _) => {
                    r.trace(&mut m);
                    m.value(v);
                }
                Job::Adopt { promise, thenable, then } => {
                    m.object(*promise);
                    m.values([thenable, then]);
                }
                Job::Call(f, args) => {
                    m.value(f);
                    m.values(args);
                }
            }
        }
        self.modules.iter().for_each(|x| x.trace(asleep.get_mut(&x.realm).unwrap_or(&mut m)));
        self.waits.iter().for_each(|w| m.object(w.promise));
        self.symbol_objects.values().for_each(|o| m.object(*o));
        if let Some(f) = self.trace_host {
            for r in (0..self.realms()).filter(|r| self.host_of(*r).is_some()) {
                f(self, r, asleep.get_mut(&r).unwrap_or(&mut m));
            }
        }
        asleep.into_iter().for_each(|(i, own)| m.dormant(i, own));
        m
    }

    // ---- Calling ----

    /// Calls any function.
    pub fn call(&mut self, f: &Value, this: Value, args: &[Value]) -> Res {
        let len = self.stack.len();
        if let Value::Obj(o) = f
            && let Kind::Function(c) = self.heap.kind(*o)
            && let Some(linked) = c.linked()
            && linked.realm == self.realm
            && self.nested <= self.limits.native
            && self.has_depth()
            && let has_machine = (linked.simple && linked.heat.is_ready())
            && (has_machine || linked.plain && linked.beat_quietly())
        {
            self.stack.push(f.clone());
            self.stack.push(this);
            self.stack.extend_from_slice(args);
            self.nested += 1;
            let depth = std::mem::take(&mut self.native_depth);
            let r = match has_machine {
                true => self.quick_call(*o, linked, len, args.len(), None),
                false => self.call_plain(*o, linked, len, args.len()),
            };
            self.native_depth = depth;
            self.nested -= 1;
            self.stack.truncate(len);
            return match r {
                Ok(v) => Ok(self.keep(v)),
                Err(e) => Err(self.keep(e)),
            };
        }
        self.stack.push(f.clone());
        self.stack.push(this);
        self.stack.extend_from_slice(args);
        let r = self.call_on_stack(args.len(), None);
        self.stack.truncate(len);
        match r {
            Ok(v) => Ok(self.keep(v)),
            Err(e) => Err(self.keep(e)),
        }
    }

    /// Runs `work`, which calls `f` many times by `call_next`.
    pub fn many_calls<X>(
        &mut self,
        f: &Value,
        this: Value,
        work: impl FnOnce(&mut Vm, &mut Calls) -> Res<X>,
    ) -> Res<X> {
        let mut c = Calls { f: f.clone(), this, frame: None, plain: None };
        if let Value::Obj(o) = f
            && let Kind::Function(f) = self.heap.kind(*o)
            && let Some(l) = f.linked()
            && l.plain
            && l.realm == self.realm
            && (!l.loose || matches!(c.this, Value::Obj(_) | Value::Undefined | Value::Null))
            && self.nested < self.limits.native
            && self.has_depth()
            && self.frames.len() + 1 < self.limits.frames
        {
            if l.loose && !matches!(c.this, Value::Obj(_)) {
                c.this = Value::Obj(self.global);
            }
            c.plain = Some((*o, l, f.upper()));
        }
        let r = work(self, &mut c);
        self.end_calls(&mut c);
        r
    }

    fn end_calls(&mut self, c: &mut Calls) {
        if let Some((_, at, stop)) = c.frame.take() {
            self.stack.truncate(at);
            self.frames.truncate(stop);
            self.back_to_caller();
        }
    }

    /// One of many calls. The frame of the function stays for the next one.
    pub fn call_next(&mut self, c: &mut Calls, args: &[Value]) -> Res {
        if let Some((f, linked, captures)) = c.plain
            && c.frame.is_none()
            && !linked.is_ready.get()
            && self.may_go_on()
            && linked.beat_quietly()
        {
            return self.call_again(f, &c.this, linked, captures, args);
        }
        self.tick()?;
        if c.frame.is_none() {
            let Value::Obj(o) = c.f else { return self.call(&c.f, c.this.clone(), args) };
            let ready = match self.heap.kind(o) {
                Kind::Function(f) => f.code.linked.get().filter(|l| {
                    l.simple
                        && l.realm == self.realm
                        && l.heat.entry.get() != 0
                        && l.code.rest.is_none()
                        && l.code.params as usize <= 8
                }),
                _ => None,
            };
            let Some(linked) = ready.map(CodeRef::of) else {
                return self.call(&c.f, c.this.clone(), args);
            };
            let (at, stop) = (self.stack.len(), self.frames.len());
            self.stack.extend([c.f.clone(), c.this.clone()]);
            self.enter_simple(o, linked, at, 0, None)?;
            self.stack.truncate(at + 2);
            c.frame = Some((linked, at, stop));
        }
        let Some((linked, at, stop)) = c.frame else { return Ok(Value::Undefined) };
        let heat = &linked.heat;
        let is_there = self.frames.len() == stop + 1 && self.stack.len() == at + 2;
        if !is_there
            || heat.entry.get() == 0
            || self.nested > self.limits.native
            || !self.has_depth()
            || !self.has_stack(heat.room.get())
        {
            self.end_calls(c);
            return self.call(&c.f, c.this.clone(), args);
        }
        let (params, locals) = (linked.code.params as usize, linked.code.locals as usize);
        self.stack.extend(args.iter().take(params).cloned());
        self.stack.resize(at + 2 + locals, Value::Undefined);
        (self.pc, self.base) = (0, at + 2);
        self.nested += 1;
        let depth = std::mem::take(&mut self.native_depth);
        let r = match self.run_known(&linked) {
            Left::Done(v) => {
                self.stack.truncate(at + 2);
                Ok(v)
            }
            left => {
                // The interpreter ends it, and takes the frame away.
                c.frame = None;
                match left {
                    Left::Error(e) => self.unwind(e, stop).and_then(|()| self.run(stop)),
                    _ => self.run(stop),
                }
            }
        };
        self.native_depth = depth;
        self.nested -= 1;
        match r {
            Ok(v) => Ok(self.keep(v)),
            Err(e) => Err(self.keep(e)),
        }
    }

    pub fn call_method(&mut self, o: &Value, name: Key, args: &[Value]) -> Res {
        let f = self.get_v(o, name)?;
        self.call(&f, o.clone(), args)
    }

    /// `new f(…args)`
    pub fn construct(&mut self, f: &Value, args: &[Value], new_target: Option<Obj>) -> Res {
        let Value::Obj(o) = f else { return Err(self.type_error("not a constructor")) };
        let len = self.stack.len();
        self.stack.push(f.clone());
        self.stack.push(Value::Empty);
        self.stack.extend_from_slice(args);
        let r = self.call_on_stack(args.len(), Some(new_target.unwrap_or(*o)));
        self.stack.truncate(len);
        r.map(|v| self.keep(v))
    }

    /// Calls a function without special wishes, once all of that is known.
    fn call_again(&mut self, f: Obj, this: &Value, linked: CodeRef, captures: *const u32, args: &[Value]) -> Res {
        let (at, stop, locals) = (self.stack.len(), self.frames.len(), linked.locals as usize);
        if at > self.limits.stack {
            return Err(self.too_deep());
        }
        if self.stack.capacity() - at < locals + 512 {
            self.stack.reserve(locals + 1024);
        }
        let args = &args[..args.len().min(linked.params as usize)];
        // SAFETY: there is room for all of it, as parameters are variables.
        unsafe {
            let to = self.stack.as_mut_ptr().add(at);
            Value::Obj(f).put(to);
            Value::copy_to(this, to.add(1));
            for (i, v) in args.iter().enumerate() {
                Value::copy_to(v, to.add(2 + i));
            }
            for i in args.len()..locals {
                Value::Undefined.put(to.add(2 + i));
            }
            self.stack.set_len(at + 2 + locals);
        }
        if let Some(caller) = self.frames.last_mut() {
            caller.pc = self.pc;
        }
        Frame::push_plain(&mut self.frames, linked, f, at + 2);
        (self.pc, self.base) = (0, at + 2);
        self.nested += 1;
        let depth = std::mem::take(&mut self.native_depth);
        let (mut code, mut captures) = (linked, captures);
        let r = match self.quick(&mut code, &mut captures, stop) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run(stop),
            Err(e) => self.unwind(e, stop).and_then(|()| self.run(stop)),
        };
        self.native_depth = depth;
        self.nested -= 1;
        match r {
            Ok(v) => Ok(self.keep(v)),
            Err(e) => Err(self.keep(e)),
        }
    }

    /// Calls a function without special wishes and without machine code, for
    /// machine code. `None` if it takes more than that.
    #[inline]
    fn call_waiting(&mut self, pc: usize, argc: usize) -> Option<Res> {
        let at = self.stack.len() - argc - 2;
        let Value::Obj(f) = self.stack[at] else { return None };
        let Kind::Function(c) = self.heap.kind(f) else { return None };
        let l = c.linked().filter(|l| l.plain && !l.is_ready.get() && l.realm == self.realm)?;
        let mut captures = c.upper();
        if !l.suits(&self.stack[at + 1]) || !self.may_go_on() || !l.beat_quietly() {
            return None;
        }
        let caller = self.frames.last_mut()?;
        caller.pc = self.pc;
        let caller = caller.code;
        if caller.heat.note_call(pc, f, &self.heap) {
            self.heap.keep(f);
        }
        if l.loose && !matches!(self.stack[at + 1], Value::Obj(_)) {
            self.stack[at + 1] = Value::Obj(self.global);
        }
        let (base, old, stop) = (at + 2, self.base, self.frames.len());
        if argc > l.params as usize {
            self.stack.truncate(base + l.params as usize);
        }
        if self.stack.capacity() < base + l.locals as usize + 512 {
            self.stack.reserve(l.locals as usize + 1024);
        }
        let top = base + l.locals as usize;
        // SAFETY: there is room for them.
        unsafe {
            let start = self.stack.as_mut_ptr();
            (self.stack.len()..top).for_each(|i| Value::Undefined.put(start.add(i)));
            self.stack.set_len(top);
        }
        Frame::push_plain(&mut self.frames, l, f, base);
        (self.pc, self.base) = (0, base);
        let mut code = l;
        let r = match self.quick(&mut code, &mut captures, stop) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run(stop),
            Err(e) => self.unwind(e, stop).and_then(|()| self.run(stop)),
        };
        if let Ok(v) = &r {
            (self.pc, self.base) = (pc + 1, old);
            caller.heat.note(pc, seen::of(v));
        }
        Some(r)
    }

    /// Runs a function without special wishes that is on the stack at `at`, as
    /// built-in functions do with those that they are given.
    fn call_plain(&mut self, f: Obj, linked: CodeRef, at: usize, argc: usize) -> Res {
        let stop = self.frames.len();
        self.enter_simple(f, linked, at, argc, None)?;
        if self.stack.capacity() - self.stack.len() < 512 {
            self.stack.reserve(1024);
        }
        let (mut code, mut captures) = (linked, self.captures_ptr());
        match self.quick(&mut code, &mut captures, stop) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run(stop),
            Err(e) => {
                self.unwind(e, stop)?;
                self.run(stop)
            }
        }
    }

    fn call_on_stack(&mut self, argc: usize, new_target: Option<Obj>) -> Res {
        let stop = self.frames.len();
        match self.begin_call(argc, new_target)? {
            Some(v) => Ok(v),
            None => self.run_again(stop),
        }
    }

    fn too_deep(&mut self) -> Value {
        self.range_error("Maximum call stack size exceeded")
    }

    /// Starts a call whose function, `this` and arguments are on the stack.
    /// Built-in functions run right away; for others a frame is made.
    /// Makes a call of `f` out of `f.call(…)` and `f.apply(…)` on the stack.
    /// Returns the number of arguments.
    #[inline]
    fn straighten(&mut self, mut argc: usize) -> Res<usize> {
        loop {
            let at = self.stack.len() - argc - 2;
            let Value::Obj(f) = self.stack[at] else { return Ok(argc) };
            let Kind::Native(n) = self.heap.kind(f) else { return Ok(argc) };
            if n.realm != self.realm {
                return Ok(argc);
            }
            if std::ptr::fn_addr_eq(n.f, crate::builtins::function::CALL) {
                if argc == 0 {
                    self.stack.push(Value::Undefined);
                    argc = 1;
                }
                self.stack.remove(at);
                argc -= 1;
            } else if std::ptr::fn_addr_eq(n.f, crate::builtins::function::APPLY) {
                let list = if argc > 1 { self.stack[at + 3].clone() } else { Value::Undefined };
                if argc > 1 && self.spread_plain(at, argc, &list) {
                    argc = self.stack.len() - at - 2;
                    continue;
                }
                let args = if list.is_nullish() { Vec::new() } else { self.scoped(&[], |vm| vm.list(&list))? };
                self.stack.resize(at + 3, Value::Undefined);
                self.stack.remove(at);
                argc = args.len();
                self.stack.extend(args);
            } else {
                return Ok(argc);
            }
        }
    }

    /// Puts the values of a list without surprises in the place of `apply`'s
    /// own arguments.
    fn spread_plain(&mut self, at: usize, argc: usize, list: &Value) -> bool {
        let Value::Obj(o) = list else { return false };
        let Some(items) = self.direct_items(*o) else { return false };
        let items = items.to_vec();
        self.stack.truncate(self.stack.len() - argc + 1);
        self.stack.remove(at);
        self.stack.extend(items);
        true
    }

    /// The elements of a list or of `arguments` without holes or anything else
    /// that somebody could notice.
    pub(crate) fn direct_items(&self, o: Obj) -> Option<&[Value]> {
        let object = self.heap.get(o);
        let items = match &object.kind {
            Kind::Array(items) if object.shape != crate::heap::NO_SHAPE => items,
            // Its length is an ordinary property, the first one.
            Kind::Arguments(items)
                if self.argument_shapes.contains(&(self.heap.generation, object.shape))
                    && matches!(object.slots.first(), Some(Value::Num(n)) if *n == items.len() as f64) =>
            {
                items
            }
            _ => return None,
        };
        let is_odd = |v: &Value| matches!(v, Value::Empty | Value::Cell(_) | Value::Accessor(..));
        (!items.iter().any(is_odd)).then_some(items)
    }

    /// Calls the function behind a property of `o`. Most of them are built in.
    /// What a field shows, or null if that is no such object, or a function has
    /// to be asked.
    pub(crate) fn field_at(&mut self, o: Obj, f: Field) -> *const Value {
        // SAFETY: what is in the heap stays there as long as nothing happens.
        let Some(Value::Obj(inner)) = (unsafe { self.private_at(o, f.0).as_ref() }) else { return std::ptr::null() };
        let at = self.private_at(*inner, f.1);
        // SAFETY: as above.
        if matches!(unsafe { at.as_ref() }, Some(Value::Accessor(..))) { std::ptr::null() } else { at }
    }

    /// Whether it is known already that this object comes from there.
    #[inline(always)]
    pub(crate) fn has_owned(&self, home: Option<Obj>, this: &Value) -> bool {
        let (Some(home), Value::Obj(o)) = (home, this) else { return false };
        let shape = self.heap.get(*o).shape;
        shape != NO_SHAPE && self.owned[(shape ^ home.0) as usize % OWNED] == (shape, home.0)
    }

    /// A built-in function that somebody has taken away from its object may not
    /// work with others.
    pub(crate) fn check_own(&mut self) -> Res<()> {
        let this = self.stack[self.base - 1].clone();
        let Some(f) = self.frames.last().map(|f| f.function) else { return Ok(()) };
        let Kind::Function(c) = self.heap.kind(f) else { return Ok(()) };
        let Some(home) = c.home.filter(|_| c.extra == Extra::Own) else { return Ok(()) };
        if self.has_owned(Some(home), &this) {
            return Ok(());
        }
        let o = match this {
            Value::Obj(o) => o,
            // The window is meant.
            Value::Undefined | Value::Null => self.global,
            _ => return Err(self.type_error("Illegal invocation")),
        };
        if !self.comes_from(o, home) {
            return Err(self.type_error("Illegal invocation"));
        }
        let shape = self.heap.get(o).shape;
        if shape != NO_SHAPE {
            self.owned[(shape ^ home.0) as usize % OWNED] = (shape, home.0);
        }
        Ok(())
    }

    fn comes_from(&self, mut o: Obj, home: Obj) -> bool {
        while let Kind::Proxy(parts, _) = self.heap.kind(o) {
            let Some((target, _)) = parts else { return false };
            o = *target;
        }
        // The class itself is no such object.
        if let Some(Value::Obj(c)) = self.heap.find(o, k::CONSTRUCTOR).map(|s| s.value)
            && self.heap.find(c, k::PROTOTYPE).is_some_and(|s| s.value.as_obj() == Some(o))
        {
            return false;
        }
        let mut last = o;
        while let Some(p) = self.heap.proto(last) {
            if p == home {
                return self.is_real.is_none_or(|f| f(self, o, home));
            }
            last = p;
        }
        // Objects of another window are as good.
        let top = std::iter::successors(Some(home), |o| self.heap.proto(*o)).last();
        last != o && Some(last) != top
    }

    pub(crate) fn ask_function(&mut self, g: Obj, o: Obj) -> Res {
        if let Kind::Native(n) = self.heap.kind(g)
            && let Some(f) = n.field
            // SAFETY: as in `field_at`.
            && let Some(v) = unsafe { self.field_at(o, f).as_ref() }
        {
            return Ok(v.clone());
        }
        let run = match self.heap.kind(g) {
            Kind::Native(n) if self.nested <= self.limits.native && n.realm == self.realm && !self.is_abroad(o) => {
                if let Some(v) = n.quick.and_then(|q| q(self, o)) {
                    return Ok(v);
                }
                match self.heap.kind(g) {
                    Kind::Native(n) => n.f,
                    _ => return Ok(Value::Undefined),
                }
            }
            _ => return self.call(&Value::Obj(g), Value::Obj(o), &[]),
        };
        self.breathe()?;
        let (at, temps) = (self.stack.len(), self.temps.len());
        self.stack.extend([Value::Obj(g), Value::Obj(o)]);
        self.native_depth += 1;
        let r = run(self, Call { base: at + 2, argc: 0, callee: g, new_target: None });
        self.native_depth -= 1;
        self.temps.truncate(temps);
        self.stack.truncate(at);
        r
    }

    fn begin_call(&mut self, argc: usize, new_target: Option<Obj>) -> Res<Option<Value>> {
        let argc = if new_target.is_none() { self.straighten(argc)? } else { argc };
        let at = self.stack.len() - argc - 2;
        let Value::Obj(f) = self.stack[at] else {
            if self.stack[at].is_all() && new_target.is_none() {
                self.stack.truncate(at);
                return Ok(Some(Value::Null));
            }
            let what = self.display(&self.stack[at].clone());
            self.stack.truncate(at);
            return Err(self.type_error(&format!("{what} is not a function")));
        };
        match self.heap.kind(f) {
            Kind::Function(_) => return self.begin_function(f, argc, new_target),
            Kind::Native(n) => {
                if new_target.is_some() && !n.is_constructor {
                    self.stack.truncate(at);
                    return Err(self.type_error("not a constructor"));
                }
                if n.realm != self.realm {
                    return self.call_abroad(n.realm, argc, new_target);
                }
                if self.nested > self.limits.native {
                    self.stack.truncate(at);
                    return Err(self.too_deep());
                }
                if self.realms.len() > 1
                    && let Some(home) = self.abroad(at, argc)
                {
                    return self.in_realm(home, |vm| vm.run_built_in(f, at, argc, new_target)).map(Some);
                }
                return self.run_built_in(f, at, argc, new_target).map(Some);
            }
            Kind::Bound(b) => {
                let (target, this, extra) = (b.target, b.this.clone(), b.args.clone());
                let new_target = new_target.map(|n| if n == f { target } else { n });
                self.stack[at] = Value::Obj(target);
                self.stack[at + 1] = this;
                let count = extra.len();
                self.stack.splice(at + 2..at + 2, extra);
                return self.begin_call(argc + count, new_target);
            }
            Kind::Proxy(Some(_), true) => {
                let args = self.stack[at + 2..].to_vec();
                let this = self.stack[at + 1].clone();
                let r = self.scoped(&[Value::Obj(f)], |vm| vm.proxy_call(f, this, args, new_target));
                self.stack.truncate(at);
                return r.map(Some);
            }
            _ => {}
        }
        self.stack.truncate(at);
        Err(self.type_error("object is not a function"))
    }

    /// Runs a built-in function that is on the stack at `at`, and takes it and
    /// everything above away.
    pub(crate) fn run_built_in(&mut self, f: Obj, at: usize, argc: usize, new_target: Option<Obj>) -> Res {
        let Kind::Native(n) = self.heap.kind(f) else { return Ok(Value::Undefined) };
        let run = n.f;
        if let Err(e) = self.breathe() {
            self.stack.truncate(at);
            return Err(e);
        }
        self.native_depth += 1;
        let temps = self.temps.len();
        let r = run(self, Call { base: at + 2, argc, callee: f, new_target });
        self.temps.truncate(temps);
        self.native_depth -= 1;
        self.stack.truncate(at);
        r
    }

    fn begin_function(&mut self, f: Obj, argc: usize, new_target: Option<Obj>) -> Res<Option<Value>> {
        use crate::ast::FunctionKind::{Arrow, Constructor, DerivedConstructor, Normal};
        let at = self.stack.len() - argc - 2;
        self.tick()?;
        let Kind::Function(c) = self.heap.kind(f) else { return Ok(None) };
        let linked = c.code.clone();
        let code = &linked.code;
        let is_abroad = linked.realm != self.realm;
        let problem = match (new_target, code.kind) {
            (None, Constructor | DerivedConstructor) if !is_abroad => {
                Some("Class constructor cannot be invoked without 'new'")
            }
            (Some(_), Normal | Constructor | DerivedConstructor) if !code.is_async && !code.is_generator => None,
            (Some(_), _) => Some("not a constructor"),
            _ => None,
        };
        if let Some(p) = problem {
            self.stack.truncate(at);
            return Err(self.type_error(p));
        }
        // `f.call(…)` has led to the world of `f` already.
        if new_target.is_none()
            && (is_abroad || self.realms.len() > 1 && self.frames.last().is_some_and(|c| c.code.realm != self.realm))
            && let Some(own) = self.counterpart(f, at)
        {
            self.stack[at] = Value::Obj(own);
            return self.begin_function(own, argc, None);
        }
        if is_abroad {
            return self.call_abroad(linked.realm, argc, new_target);
        }
        if self.frames.len() >= self.limits.frames || self.stack.len() > self.limits.stack {
            self.stack.truncate(at);
            return Err(self.too_deep());
        }
        if let Some(n) = new_target
            && code.kind != DerivedConstructor
        {
            let made = self.scoped(&[Value::Obj(n)], |vm| {
                let proto = vm.proto_from(n, Proto::Object)?;
                Ok(Value::Obj(vm.alloc(Some(proto), Kind::Ordinary)))
            });
            match made {
                Ok(o) => self.stack[at + 1] = o,
                Err(e) => {
                    self.stack.truncate(at);
                    return Err(e);
                }
            }
        } else if new_target.is_none() && !code.strict && code.kind != Arrow {
            match &self.stack[at + 1] {
                Value::Obj(_) => {}
                Value::Undefined | Value::Null => self.stack[at + 1] = Value::Obj(self.global),
                v => {
                    let v = v.clone();
                    self.stack[at + 1] = Value::Obj(self.to_object(&v)?);
                }
            }
        }
        // From here on the real code is needed, not only its description.
        let linked = self.linked(&linked);
        let code = &linked.code;
        let base = at + 2;
        let params = code.params as usize;
        let args = code.wants_arguments.then(|| self.stack[base..].into());
        let rest = code.rest.map(|slot| (slot, self.stack.get(base + params..).unwrap_or_default().to_vec()));
        self.stack.truncate(base + params);
        self.stack.resize(base + code.locals as usize, Value::Undefined);
        if let Some((slot, items)) = rest {
            let a = self.make_with(Proto::Array, || Kind::Array(items));
            self.stack[base + slot as usize] = Value::Obj(a);
        }
        if let Some(caller) = self.frames.last_mut() {
            caller.pc = self.pc;
        }
        let (is_async, is_generator) = (code.is_async, code.is_generator);
        self.frames.push(Frame { code: linked, function: f, pc: 0, base, new_target, args, generator: None });
        (self.pc, self.base) = (0, base);
        if is_async || is_generator {
            return self.begin_generator(f, is_async, is_generator).map(Some);
        }
        Ok(None)
    }

    /// The prototype for an object made by `new_target`.
    pub fn proto_from(&mut self, new_target: Obj, default: Proto) -> Res<Obj> {
        match self.get(new_target, k::PROTOTYPE)? {
            Value::Obj(p) => Ok(p),
            _ => {
                let realm = self.function_realm(new_target)?;
                Ok(if realm == self.realm {
                    self.proto(default)
                } else {
                    self.realms[realm as usize].protos[default as usize]
                })
            }
        }
    }

    /// For built-in constructors, which may be the parent of a class.
    pub fn new_for(&mut self, c: Call, default: Proto, kind: Kind) -> Res<Obj> {
        let proto = match c.new_target {
            Some(n) if n != c.callee => self.proto_from(n, default)?,
            _ => self.proto(default),
        };
        Ok(self.alloc(Some(proto), kind))
    }

    // ---- Generators ----

    fn begin_generator(&mut self, f: Obj, is_async: bool, is_generator: bool) -> Res {
        let stop = self.frames.len() - 1;
        let p = if is_async { Proto::AsyncGenerator } else { Proto::Generator };
        let g = Generator {
            is_async,
            state: GeneratorState::Running,
            frame: None,
            spare: Vec::new(),
            promise: None,
            queue: VecDeque::new(),
        };
        let g = self.scoped(&[], |vm| {
            let proto = if is_generator {
                match vm.get(f, k::PROTOTYPE) {
                    Ok(Value::Obj(p)) => p,
                    _ => vm.proto(p),
                }
            } else {
                vm.proto(Proto::Object)
            };
            vm.heap.alloc(Some(proto), Kind::Generator(Box::new(g)))
        });
        if let Some(frame) = self.frames.last_mut() {
            frame.generator = Some(g);
        }
        if is_generator {
            // Runs until the parameters are ready.
            self.guarded(Value::Obj(g), |vm| vm.run_again(stop))?;
            return Ok(Value::Obj(g));
        }
        let promise = self.scoped(&[Value::Obj(g)], |vm| vm.new_promise());
        if let Kind::Generator(g) = self.heap.kind_mut(g) {
            g.promise = Some(promise);
        }
        self.guarded(Value::Obj(g), |vm| {
            let r = vm.run_again(stop);
            vm.after_async(g, r);
        });
        Ok(Value::Obj(promise))
    }

    /// Keeps `v` on the stack, below what runs now, while `f` runs.
    fn guarded<X>(&mut self, v: Value, f: impl FnOnce(&mut Vm) -> X) -> X {
        self.held.push(Some(v));
        let i = self.held.len() - 1;
        let r = f(self);
        self.held[i] = None;
        while matches!(self.held.last(), Some(None)) {
            self.held.pop();
        }
        r
    }

    /// Runs scripts on behalf of a built-in function. What that one uses is
    /// protected, so garbage may be collected in between.
    fn run_again(&mut self, stop: usize) -> Res {
        if self.nested > self.limits.native {
            let e = self.too_deep();
            self.unwind(e, stop)?;
        }
        self.nested += 1;
        let depth = std::mem::take(&mut self.native_depth);
        let r = self.run(stop);
        self.native_depth = depth;
        self.nested -= 1;
        r
    }

    /// Goes on with a function that stopped. `mode`: 0 for a value, 1 for an
    /// error, 2 for `return`. `stopped` then tells why it stopped again.
    pub fn resume(&mut self, g: Obj, mode: i32, v: Value) -> Res {
        let saved = match self.heap.kind(g) {
            Kind::Generator(g) => g.frame.as_ref(),
            _ => None,
        };
        match saved.map(|s| s.frame.code.realm) {
            Some(realm) if realm != self.realm => self.in_realm(realm, |vm| vm.resume_here(g, mode, v)),
            _ => self.resume_here(g, mode, v),
        }
    }

    fn resume_here(&mut self, g: Obj, mode: i32, v: Value) -> Res {
        let Kind::Generator(gen_) = self.heap.kind_mut(g) else { return Err(self.type_error("not a generator")) };
        let Some(saved) = gen_.frame.take() else { return Err(self.type_error("generator is already running")) };
        let fresh = gen_.state == GeneratorState::Start;
        gen_.state = GeneratorState::Running;
        let stop = self.frames.len();
        if let Some(f) = self.frames.last_mut() {
            f.pc = self.pc;
        }
        let SavedFrame { mut frame, mut stack, awaiting } = *saved;
        frame.base = self.stack.len() + 2;
        (self.pc, self.base) = (frame.pc, frame.base);
        self.stack.append(&mut stack);
        if let Kind::Generator(g) = self.heap.kind_mut(g) {
            g.spare = stack;
        }
        self.frames.push(frame);
        let mut error = None;
        if awaiting && mode == 1 {
            error = Some(v);
        } else if !fresh {
            self.stack.push(v);
            if !awaiting {
                self.stack.push(Value::Num(f64::from(mode)));
            }
        }
        self.stopped = Stop::Done;
        let r = match error {
            Some(e) => self.unwind(e, stop).and_then(|()| self.run_again(stop)),
            None => self.run_again(stop),
        };
        let ended = r.is_err() || self.stopped == Stop::Done;
        if ended && let Kind::Generator(g) = self.heap.kind_mut(g) {
            g.state = GeneratorState::Done;
        }
        if r.is_err() {
            self.stopped = Stop::Done;
        }
        r.map(|v| self.keep(v))
    }

    /// Puts the running frame aside.
    fn suspend(&mut self, state: GeneratorState, awaiting: bool) {
        let Some(mut frame) = self.frames.pop() else { return };
        frame.pc = self.pc;
        let from = frame.base - 2;
        let g = frame.generator;
        self.back_to_caller();
        if let Some(g) = g
            && let Kind::Generator(g) = self.heap.kind_mut(g)
        {
            let mut stack = std::mem::take(&mut g.spare);
            stack.extend(self.stack.drain(from..));
            g.state = state;
            g.frame = Some(Box::new(SavedFrame { frame, stack, awaiting }));
        }
        self.stack.truncate(from);
    }

    pub(crate) fn back_to_caller(&mut self) {
        (self.pc, self.base) = self.frames.last().map_or((0, 0), |f| (f.pc, f.base));
    }

    // ---- The interpreter ----

    /// Runs until only `stop` frames are left.
    pub(crate) fn run(&mut self, stop: usize) -> Res {
        loop {
            match self.execute::<false>(stop) {
                Ok(v) => return Ok(v),
                Err(e) => self.unwind(e, stop)?,
            }
        }
    }

    /// Takes away the frames above `stop` whose only task is to return what the
    /// next one returns, as strict code may expect. That is done only when room
    /// gets scarce, so that error messages can name all callers as long as
    /// possible.
    #[cold]
    fn drop_waiting(&mut self, stop: usize) {
        let count = self.frames.len();
        if count < stop + 3 {
            return;
        }
        // The first one may have a caller that wants more than the value.
        let mut kept = stop + 1;
        let mut end = self.frames[kept].base - 2;
        for i in stop + 1..count {
            let from = self.frames[i].base - 2;
            let to = self.frames.get(i + 1).map_or(self.stack.len(), |f| f.base - 2);
            if i + 1 < count && self.frames[i].only_waits() {
                continue;
            }
            for (a, b) in (end..).zip(from..to) {
                self.stack.swap(a, b);
            }
            self.frames[i].base = end + 2;
            end += to - from;
            self.frames.swap(kept, i);
            kept += 1;
        }
        self.frames.truncate(kept);
        self.stack.truncate(end);
        self.base = self.frames[kept - 1].base;
    }

    /// Finds who catches an error. The code there runs next.
    pub(crate) fn unwind(&mut self, e: Value, stop: usize) -> Res<()> {
        while self.frames.len() > stop {
            let Some(f) = self.frames.last() else { break };
            let pc = self.pc.saturating_sub(1) as u32;
            let code = &f.code.code;
            let handler = code.handlers.iter().find(|h| (h.start..h.end).contains(&pc)).copied();
            if let Some(h) = handler.filter(|_| !self.terminated) {
                let height = self.base + code.locals as usize + h.depth as usize;
                self.stack.resize(height, Value::Undefined);
                self.stack.push(e);
                self.pc = h.target as usize;
                return Ok(());
            }
            self.stack.truncate(f.base - 2);
            self.frames.pop();
            self.back_to_caller();
        }
        Err(e)
    }

    #[inline(always)]
    fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or_default()
    }

    #[inline(always)]
    fn push(&mut self, v: Value) {
        self.stack.push(v);
    }

    /// Where the next value on the stack goes.
    #[inline(always)]
    fn next_place(&mut self) -> *mut Value {
        if self.stack.len() == self.stack.capacity() {
            self.stack.reserve(64);
        }
        // SAFETY: there is room for one more.
        unsafe { self.stack.as_mut_ptr().add(self.stack.len()) }
    }

    #[inline(always)]
    fn push_copy(&mut self, at: usize) {
        debug_assert!(at < self.stack.len());
        let to = self.next_place();
        // SAFETY: the compiler gives every variable a place in the frame, and
        // `next_place` one more.
        unsafe {
            Value::copy_to(self.stack.as_ptr().add(at), to);
            self.stack.set_len(self.stack.len() + 1);
        }
    }

    /// Writes a simple value on top of the stack.
    #[inline(always)]
    fn push_num(&mut self, n: f64) {
        let to = self.next_place();
        // SAFETY: a place of its own.
        unsafe {
            to.write(Value::Num(n));
            self.stack.set_len(self.stack.len() + 1);
        }
    }

    /// The top becomes the value at `at`, below it.
    #[inline(always)]
    fn move_top(&mut self, at: usize) {
        let top = self.stack.len() - 1;
        debug_assert!(at < top);
        // SAFETY: both are places in the stack, and what was there is dropped
        // once. The top is gone afterwards without being dropped.
        unsafe {
            let p = self.stack.as_mut_ptr();
            let (from, to) = (p.add(top), p.add(at));
            if let Value::Num(n) = &*from {
                let n = *n;
                self.stack.set_len(top);
                if let Value::Str(_) | Value::BigInt(_) = &*to {
                    std::ptr::drop_in_place(to);
                }
                Value::Num(n).put(to);
                return;
            }
            self.stack.set_len(top);
            let v = from.read();
            *to = v;
        }
    }

    #[inline(always)]
    fn top(&self) -> &Value {
        self.stack.last().unwrap_or(&Value::Undefined)
    }

    #[inline(always)]
    fn local(&self, i: u32) -> &Value {
        &self.stack[self.base + i as usize]
    }

    fn local_cell(&self, i: u32) -> CellId {
        if let Value::Cell(c) = self.local(i) { *c } else { CellId(0) }
    }

    fn upper_cell(&self, i: u32) -> CellId {
        let f = self.frames.last().map(|f| f.function);
        match f.map(|f| self.heap.kind(f)) {
            Some(Kind::Function(c)) => c.captures[i as usize],
            _ => CellId(0),
        }
    }

    fn not_ready(&mut self, name: &str) -> Value {
        if name == "this" || name == "%this" {
            return self.reference_error(
                "Must call super constructor in derived class before accessing 'this' or returning from it",
            );
        }
        self.reference_error(&format!("Cannot access '{name}' before initialization"))
    }

    /// Now and then: is it time to collect, or to stop?
    fn tick(&mut self) -> Res<()> {
        if self.heap.is_due() {
            self.collect_some();
        }
        self.breathe()
    }

    /// Whether a list of `n` values is not too much.
    pub fn has_room(&mut self, n: usize) -> Res<()> {
        if self.heap.in_use() + n.saturating_mul(size_of::<Value>()) > self.limits.memory {
            return Err(self.range_error("Invalid array length"));
        }
        Ok(())
    }

    /// Whether a text of this length is allowed.
    pub fn fits(&mut self, length: usize) -> Res<()> {
        if length > crate::value::MAX_STRING { Err(self.range_error("Invalid string length")) } else { Ok(()) }
    }

    /// Built-in functions with long loops call this in each round, so they can
    /// be stopped like everything else.
    #[inline]
    pub fn breathe(&mut self) -> Res<()> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks & 0xFFF == 0 || self.terminated || self.ticks & 7 == 0 && long_texts() > self.limits.memory {
            return self.look_around();
        }
        Ok(())
    }

    #[cold]
    fn look_around(&mut self) -> Res<()> {
        let over = self.deadline.is_some_and(|d| Instant::now() > d);
        let asked = self.interrupt.as_ref().is_some_and(|i| i.load(Ordering::Relaxed));
        self.terminated |= over || asked || self.heap.in_use() > self.limits.memory;
        if self.terminated { Err(self.range_error("Script ran for too long")) } else { Ok(()) }
    }

    #[allow(clippy::cognitive_complexity)]
    fn execute<const ONCE: bool>(&mut self, stop: usize) -> Res {
        const { assert!(size_of::<Op>() == 8) };
        let Some(frame) = self.frames.last() else { return Ok(Value::Undefined) };
        let mut linked = frame.code;
        let mut upper = self.captures_ptr();
        let mut ops = linked.ops;
        // SAFETY: the compiler counts the variables a function takes along,
        // and the running function keeps them.
        macro_rules! upper {
            ($i:expr) => {
                unsafe { CellId(*upper.add($i as usize)) }
            };
        }
        macro_rules! reload {
            () => {
                if let Some(f) = self.frames.last() {
                    linked = f.code;
                    ops = linked.ops;
                    upper = self.captures_ptr();
                }
            };
        }
        // Two numbers are the usual case for all operators. The result takes
        // the place of the first; forgetting a number costs nothing.
        macro_rules! arithmetic {
            ($a:ident, $b:ident, $fast:expr, $slow:expr) => {{
                let n = self.stack.len();
                if let [.., Value::Num(first), Value::Num(second)] = &mut self.stack[..] {
                    let ($a, $b) = (*first, *second);
                    *first = $fast;
                    // SAFETY: a number needs no dropping.
                    unsafe { self.stack.set_len(n - 1) };
                } else {
                    debug_assert!(n >= 2);
                    linked.heat.note(self.pc - 1, seen::OTHER);
                    let ($b, $a) = (self.pop(), self.pop());
                    let v = self.scoped(&[$a.clone(), $b.clone()], |vm| $slow(vm, $a, $b))?;
                    self.push(v);
                }
            }};
        }
        macro_rules! comparison {
            ($a:ident, $b:ident, $fast:expr) => {{
                if let [.., Value::Num($a), Value::Num($b)] = &self.stack[..] {
                    let v = $fast;
                    let n = self.stack.len() - 1;
                    // SAFETY: both are numbers, which need no dropping.
                    unsafe {
                        self.stack.set_len(n);
                        self.stack.as_mut_ptr().add(n - 1).write(Value::Bool(v));
                    }
                } else {
                    linked.heat.note(self.pc - 1, seen::OTHER);
                    let ($b, $a) = (self.pop(), self.pop());
                    let v =
                        self.scoped(&[$a.clone(), $b.clone()], |vm| vm.compare(linked.code.ops[vm.pc - 1], $a, $b))?;
                    self.push(v);
                }
            }};
        }
        macro_rules! compare_jump {
            ($a:ident, $b:ident, $t:ident, $op:expr, $fast:expr) => {{
                let yes = if let [.., Value::Num($a), Value::Num($b)] = &self.stack[..] {
                    let yes = $fast;
                    // SAFETY: numbers need no dropping.
                    unsafe { self.stack.set_len(self.stack.len() - 2) };
                    yes
                } else {
                    linked.heat.note(self.pc - 1, seen::OTHER);
                    let ($b, $a) = (self.pop(), self.pop());
                    self.scoped(&[$a.clone(), $b.clone()], |vm| vm.compare($op, $a, $b))?.truthy()
                };
                if !yes {
                    self.pc = $t as usize;
                }
            }};
        }
        macro_rules! seen {
            ($v:expr) => {
                if linked.is_warm.get() {
                    linked.heat.note(self.pc - 1, seen::of($v))
                }
            };
        }
        // Pushes a copy of a value that is somewhere in the heap.
        macro_rules! push_from {
            ($from:expr) => {{
                let from: *const Value = $from;
                let to = self.next_place();
                // SAFETY: a value that is there, and a new place.
                unsafe {
                    Value::copy_to(from, to);
                    seen!(&*to);
                    self.stack.set_len(self.stack.len() + 1);
                }
            }};
        }
        // The function returns this.
        macro_rules! finish {
            ($v:expr) => {{
                let mut v = $v;
                let Some(frame) = self.frames.last() else { return Ok(v) };
                if frame.new_target.is_some() && !matches!(v, Value::Obj(_)) {
                    v = match self.constructed(&linked.code, &v) {
                        Ok(v) => v,
                        Err(e) => {
                            // The function has ended; it cannot catch this.
                            self.stack.truncate(self.base - 2);
                            self.frames.pop();
                            self.back_to_caller();
                            return Err(e);
                        }
                    };
                }
                if frame_generator(self) {
                    self.stopped = Stop::Done;
                }
                self.stack.truncate(self.base - 2);
                self.frames.pop();
                self.back_to_caller();
                if self.frames.len() <= stop {
                    return Ok(v);
                }
                reload!();
                if self.pc > 0 {
                    seen!(&v);
                }
                self.push(v);
            }};
        }
        macro_rules! crowded {
            () => {
                if self.frames.len() + 1 >= self.limits.frames || self.stack.len() + 256 > self.limits.stack {
                    self.drop_waiting(stop);
                }
            };
        }
        // Machine code goes on from `self.pc` if there is some.
        macro_rules! machine {
            () => {
                if !ONCE && linked.beat() {
                    match self.run_machine(&linked, self.pc) {
                        Left::Error(e) => return Err(e),
                        Left::Refused | Left::GoOn => {}
                        Left::Done(v) => finish!(v),
                    }
                }
            };
        }
        if self.pc == 0 {
            machine!();
        }
        let mut first = true;
        loop {
            if ONCE && !std::mem::take(&mut first) {
                return Ok(Value::Undefined);
            }
            if !ONCE {
                if self.stack.capacity() - self.stack.len() < 512 {
                    self.stack.reserve(1024);
                }
                if let Some(v) = self.quick(&mut linked, &mut upper, stop)? {
                    return Ok(v);
                }
                ops = linked.ops;
            }
            // SAFETY: every jump goes to an instruction, and the last one
            // never goes on.
            debug_assert!(self.pc < linked.code.ops.len());
            let op = unsafe { *ops.add(self.pc) };
            self.pc += 1;
            match op {
                Op::Nop => {}
                Op::Const(i) => match &linked.consts[i as usize] {
                    Value::Num(n) => self.push_num(*n),
                    v => self.push(v.clone()),
                },
                Op::Int(i) => self.push_num(f64::from(i)),
                Op::Undefined => self.push(Value::Undefined),
                Op::Null => self.push(Value::Null),
                Op::True => self.push(Value::Bool(true)),
                Op::False => self.push(Value::Bool(false)),
                Op::Special(s) => {
                    let v = self.special(s);
                    self.push(v);
                }
                Op::Pop => drop(self.pop()),
                Op::Dup => self.push(self.top().clone()),
                Op::Dup2 => {
                    let n = self.stack.len();
                    self.push(self.stack[n - 2].clone());
                    self.push(self.stack[n - 1].clone());
                }
                Op::Swap => {
                    let n = self.stack.len();
                    self.stack.swap(n - 1, n - 2);
                }
                Op::Nip => self.move_top(self.stack.len() - 2),
                Op::Rot3 => {
                    let n = self.stack.len();
                    self.stack[n - 3..].rotate_right(1);
                }
                Op::Rot4 => {
                    let n = self.stack.len();
                    self.stack[n - 4..].rotate_right(1);
                }
                Op::Own => self.check_own()?,
                Op::Prologue => {
                    if linked.prepares {
                        self.prologue(&linked.code);
                    }
                }

                // ---- Variables ----
                Op::GetLocal(i) => self.push_copy(self.base + i as usize),
                Op::GetLocals(a, b) => {
                    self.push_copy(self.base + a as usize);
                    self.push_copy(self.base + b as usize);
                }
                Op::StepUp(i) | Op::StepDown(i) => {
                    let d = if matches!(op, Op::StepUp(_)) { 1i32 } else { -1 };
                    let at = self.base + i as usize;
                    if let Value::Num(n) = &mut self.stack[at] {
                        *n += f64::from(d);
                    } else {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                        let v = self.stack[at].clone();
                        let v = match self.scoped(&[], |vm| vm.to_numeric(&v))? {
                            Value::Num(n) => Value::Num(n + f64::from(d)),
                            Value::BigInt(b) => {
                                Value::BigInt(Rc::new(b.add(&BigInt::from_i64(d.into())).unwrap_or_default()))
                            }
                            v => v,
                        };
                        self.stack[at] = v;
                    }
                }
                Op::UnlessLt(t) => compare_jump!(a, b, t, Op::Lt, a < b),
                Op::UnlessLe(t) => compare_jump!(a, b, t, Op::Le, a <= b),
                Op::UnlessGt(t) => compare_jump!(a, b, t, Op::Gt, a > b),
                Op::UnlessGe(t) => compare_jump!(a, b, t, Op::Ge, a >= b),
                Op::UnlessEq(t) | Op::UnlessNe(t) => {
                    let (b, a) = (self.pop(), self.pop());
                    if a.strict_eq(&b) != matches!(op, Op::UnlessEq(_)) {
                        self.pc = t as usize;
                    }
                }
                Op::GetLocalProp(a, i) => {
                    let i = u32::from(i);
                    let from = self.cached_at(&linked, i, self.local(u32::from(a)));
                    if !from.is_null() {
                        push_from!(from);
                        continue;
                    }
                    if let Some(g) = self.getter_at(&linked, i, self.local(u32::from(a))) {
                        let o = self.local(u32::from(a)).clone();
                        let v = self.scoped(&[], |vm| vm.call(&Value::Obj(g), o, &[]))?;
                        seen!(&v);
                        self.push(v);
                        continue;
                    }
                    if let Value::Str(_) = self.local(u32::from(a)) {
                        linked.heat.note(self.pc - 1, seen::TYPED);
                    }
                    let v = match self.cached(&linked, i, self.local(u32::from(a))) {
                        Some(v) => v,
                        None => {
                            let o = self.local(u32::from(a)).clone();
                            self.get_named(&linked, i, &o)?
                        }
                    };
                    seen!(&v);
                    self.push(v);
                }
                Op::GetThisProp(i) => {
                    let from = self.cached_at(&linked, i, &self.stack[self.base - 1]);
                    if !from.is_null() {
                        push_from!(from);
                        continue;
                    }
                    if let Some(g) = self.getter_at(&linked, i, &self.stack[self.base - 1]) {
                        let o = self.stack[self.base - 1].clone();
                        let v = self.scoped(&[], |vm| vm.call(&Value::Obj(g), o, &[]))?;
                        seen!(&v);
                        self.push(v);
                        continue;
                    }
                    let v = match self.cached(&linked, i, &self.stack[self.base - 1]) {
                        Some(v) => v,
                        None => {
                            let o = self.stack[self.base - 1].clone();
                            self.get_named(&linked, i, &o)?
                        }
                    };
                    seen!(&v);
                    self.push(v);
                }
                Op::SetLocal(i) => self.move_top(self.base + i as usize),
                Op::GetLocalCheck(i) => {
                    if self.local(i).is_empty() {
                        return Err(self.not_ready(&linked.code.local_names[i as usize]));
                    }
                    self.push(self.local(i).clone());
                }
                Op::SetLocalCheck(i) => {
                    if self.local(i).is_empty() {
                        return Err(self.not_ready(&linked.code.local_names[i as usize]));
                    }
                    let v = self.pop();
                    let at = self.base + i as usize;
                    self.stack[at] = v;
                }
                Op::Declare(i) => {
                    let at = self.base + i as usize;
                    self.stack[at] = Value::Empty;
                }
                Op::DeclareCell(i) => {
                    let c = self.heap.new_cell(Value::Empty);
                    let at = self.base + i as usize;
                    self.stack[at] = Value::Cell(c);
                }
                Op::CopyCell(i) => {
                    let v = self.heap.cell(self.local_cell(i)).clone();
                    let c = self.heap.new_cell(v);
                    let at = self.base + i as usize;
                    self.stack[at] = Value::Cell(c);
                }
                Op::GetCell(i) => push_from!(self.heap.cell(self.local_cell(i))),
                Op::SetCell(i) => {
                    let v = self.pop();
                    let c = self.local_cell(i);
                    self.heap.set_cell(c, v);
                }
                Op::GetCellCheck(i) => {
                    let from = self.heap.cell(self.local_cell(i));
                    if from.is_empty() {
                        return Err(self.not_ready(&linked.code.local_names[i as usize]));
                    }
                    push_from!(from);
                }
                Op::SetCellCheck(i) => {
                    let c = self.local_cell(i);
                    if self.heap.cell(c).is_empty() {
                        return Err(self.not_ready(&linked.code.local_names[i as usize]));
                    }
                    let v = self.pop();
                    self.heap.set_cell(c, v);
                }
                Op::GetUp(i) => push_from!(self.heap.cell(upper!(i))),
                Op::GetUpFree(i) => {
                    push_from!(self.heap.cell(upper!(i)));
                    self.push(Value::Undefined);
                }
                Op::ArgsLength => {
                    let n = self.frames.last().and_then(|f| f.args.as_ref()).map_or(0, |a| a.len());
                    self.push(Value::from(n));
                }
                Op::ArgsItem => {
                    let key = self.pop();
                    let known = self.args_item(&key).cloned();
                    let v = match known {
                        Some(v) => v,
                        None => self.scoped(std::slice::from_ref(&key), |vm| {
                            // Something odd: now the object is needed.
                            let Some(f) = vm.frames.last() else { return Ok(Value::Undefined) };
                            let args = f.args.as_deref().unwrap_or_default().to_vec();
                            let (function, strict) = (f.function, f.code.code.strict || f.code.code.odd_params);
                            let o = vm.new_arguments(args, function, strict);
                            let o = vm.keep(o);
                            vm.get_computed(&o, &key)
                        })?,
                    };
                    seen!(&v);
                    self.push(v);
                }
                Op::UnlessLocal(a, t) => {
                    if !self.local(a.into()).truthy() {
                        self.pc = t as usize;
                    }
                }
                Op::KeepLocal(i) => {
                    let at = self.base + i as usize;
                    self.stack[at] = self.top().clone();
                }
                Op::SetUp(i) => {
                    let v = self.pop();
                    let c = upper!(i);
                    self.heap.set_cell(c, v);
                }
                Op::GetUpCheck(i) => {
                    let from = self.heap.cell(upper!(i));
                    if from.is_empty() {
                        return Err(self.not_ready(&linked.code.capture_names[i as usize]));
                    }
                    push_from!(from);
                }
                Op::SetUpCheck(i) => {
                    let c = upper!(i);
                    if self.heap.cell(c).is_empty() {
                        return Err(self.not_ready(&linked.code.capture_names[i as usize]));
                    }
                    let v = self.pop();
                    self.heap.set_cell(c, v);
                }
                Op::BindThisLocal(i) => {
                    let v = self.pop();
                    if !self.local(i).is_empty() {
                        return Err(self.reference_error("Super constructor may only be called once"));
                    }
                    let at = self.base + i as usize;
                    self.stack[at] = v;
                }
                Op::BindThisCell(_) | Op::BindThisUp(_) => {
                    let c = match op {
                        Op::BindThisCell(i) => self.local_cell(i),
                        Op::BindThisUp(i) => upper!(i),
                        _ => CellId(0),
                    };
                    let v = self.pop();
                    if !self.heap.cell(c).is_empty() {
                        return Err(self.reference_error("Super constructor may only be called once"));
                    }
                    self.heap.set_cell(c, v);
                }
                Op::WithFind(i) => {
                    let (o, key) = (self.top().clone(), linked.places[i as usize].key);
                    let found = self.scoped(&[], |vm| {
                        let o = vm.to_object(&o)?;
                        if !vm.has(o, key)? {
                            return Ok(false);
                        }
                        Res::Ok(match vm.get(o, k::UNSCOPABLES)? {
                            Value::Obj(u) => !vm.get(u, key)?.truthy(),
                            _ => true,
                        })
                    })?;
                    self.push(Value::Bool(found));
                }
                Op::SetWith(i) => {
                    let (v, o) = (self.pop(), self.pop());
                    let (key, strict) = (linked.places[i as usize].key, linked.strict);
                    self.scoped(&[v.clone(), o.clone()], |vm| vm.set_with_name(&o, key, v, strict))?;
                }
                Op::GetWith(i) => {
                    let (o, key) = (self.pop(), linked.places[i as usize].key);
                    let strict = linked.strict;
                    let v = self.scoped(std::slice::from_ref(&o), |vm| vm.get_with_name(&o, key, strict))?;
                    self.push(v);
                }
                Op::SetHome => {
                    let n = self.stack.len();
                    if let (f, Value::Obj(o)) = (self.stack[n - 1].clone(), self.stack[n - 3].clone()) {
                        self.make_method(&f, o);
                    }
                }
                Op::NewScope => {
                    let o = self.new_scope();
                    self.push(Value::Obj(o));
                }
                Op::AddVar(i) => {
                    let o = self.pop();
                    self.add_var(&o, linked.places[i as usize].key);
                }
                Op::DirectEval(argc) => {
                    crowded!();
                    let scope = self.pop();
                    let argc = if argc == u32::MAX {
                        let args = self.pop();
                        let args = self.array_items(&args);
                        let n = args.len();
                        self.stack.extend(args);
                        n
                    } else {
                        argc as usize
                    };
                    let at = self.stack.len() - argc - 2;
                    if self.is_eval(&self.stack[at]) {
                        let v = self.stack.get(at + 2).cloned().unwrap_or_default();
                        let v = self.code_text(v);
                        self.stack.truncate(at);
                        let v = match (&v, scope.as_obj()) {
                            (Value::Str(s), Some(o)) => {
                                self.scoped(std::slice::from_ref(&scope), |vm| vm.direct_eval(o, s))?
                            }
                            _ => v,
                        };
                        self.push(v);
                        continue;
                    }
                    if !matches!(self.stack[at], Value::Obj(o) if self.heap.kind(o).is_callable()) {
                        return Err(self.not_callable(&linked, at));
                    }
                    match self.begin_call(argc, None)? {
                        Some(v) => self.push(v),
                        None => reload!(),
                    }
                }
                Op::DeleteGlobal(i) => {
                    let key = linked.places[i as usize].key;
                    let gone = self.scoped(&[], |vm| vm.delete_global(key))?;
                    self.push(Value::Bool(gone));
                }
                Op::GlobalFunction(i, in_eval) => {
                    let (f, key) = (self.pop(), linked.places[i as usize].key);
                    self.scoped(std::slice::from_ref(&f), |vm| vm.define_global_function(key, f.clone(), in_eval))?;
                }
                Op::GetGlobal(i) => {
                    let from = self.global_at(&linked, i);
                    if !from.is_null() {
                        push_from!(from);
                        continue;
                    }
                    let v = self.get_global(&linked, i, true)?;
                    seen!(&v);
                    self.push(v);
                }
                Op::GetGlobalOrUndefined(i) => {
                    let from = self.global_at(&linked, i);
                    if !from.is_null() {
                        push_from!(from);
                        continue;
                    }
                    let v = self.get_global(&linked, i, false)?;
                    seen!(&v);
                    self.push(v);
                }
                Op::SetGlobal(i) => {
                    let v = self.pop();
                    self.set_global(&linked, i, v)?;
                }
                Op::InitGlobal(i) => {
                    let v = self.pop();
                    if let Some((c, _)) = self.lexicals.get(&linked.places[i as usize].key) {
                        self.heap.set_cell(*c, v);
                    }
                }

                // ---- Properties ----
                Op::GetProp(i) => {
                    let from = self.cached_at(&linked, i, self.top());
                    if let (Value::Obj(_), false) = (self.top(), from.is_null()) {
                        let n = self.stack.len();
                        // SAFETY: a value that is there takes the place of an
                        // object, which needs no dropping.
                        unsafe {
                            let to = self.stack.as_mut_ptr().add(n - 1);
                            Value::copy_to(from, to);
                            seen!(&*to);
                        }
                        continue;
                    }
                    if let Some(g) = self.getter_at(&linked, i, self.top()) {
                        let o = self.top().clone();
                        let v = self.scoped(&[], |vm| vm.call(&Value::Obj(g), o, &[]))?;
                        seen!(&v);
                        if let Some(t) = self.stack.last_mut() {
                            *t = v;
                        }
                        continue;
                    }
                    let v = match self.cached(&linked, i, self.top()) {
                        Some(v) => v,
                        None => {
                            let o = self.top().clone();
                            self.get_named(&linked, i, &o)?
                        }
                    };
                    seen!(&v);
                    if matches!(self.top(), Value::Str(_)) {
                        linked.heat.note(self.pc - 1, seen::TYPED);
                    }
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::GetMethod(i) => {
                    let from = self.cached_at(&linked, i, self.top());
                    if let (Value::Obj(o), false) = (self.top(), from.is_null()) {
                        let o = *o;
                        let to = self.next_place();
                        let n = self.stack.len();
                        // SAFETY: as above; the object moves one place up.
                        unsafe {
                            to.write(Value::Obj(o));
                            self.stack.set_len(n + 1);
                            Value::copy_to(from, to.sub(1));
                            seen!(&*to.sub(1));
                        }
                        continue;
                    }
                    let f = match self.cached(&linked, i, self.top()) {
                        Some(v) => v,
                        None => {
                            let o = self.top().clone();
                            self.get_named(&linked, i, &o)?
                        }
                    };
                    seen!(&f);
                    if matches!(self.top(), Value::Str(_)) {
                        linked.heat.note(self.pc - 1, seen::TYPED);
                    }
                    let n = self.stack.len();
                    let o = std::mem::replace(&mut self.stack[n - 1], f);
                    self.push(o);
                }
                Op::SetProp(i) => {
                    let n = self.stack.len();
                    if !self.set_cached(&linked, i, n) {
                        let (o, v) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                        self.set_named(&linked, i, &o, v)?;
                    }
                    let v = self.pop();
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::GetIndex | Op::GetIndexMethod => {
                    let n = self.stack.len();
                    if op == Op::GetIndex
                        && let [.., Value::Obj(o), Value::Num(key)] = &self.stack[..]
                        && let Kind::Array(items) = self.heap.kind(*o)
                        && let Some(v) = items.get(*key as usize)
                        && *key as usize as f64 == *key
                        && !v.is_empty()
                    {
                        let from = std::ptr::from_ref(v);
                        // SAFETY: neither an object nor a number needs
                        // dropping, and the element is in the heap.
                        unsafe {
                            self.stack.set_len(n - 1);
                            let to = self.stack.as_mut_ptr().add(n - 2);
                            Value::copy_to(from, to);
                            seen!(&*to);
                        }
                        continue;
                    }
                    let v = match self.element(&self.stack[n - 2], &self.stack[n - 1]) {
                        Some(v) => v,
                        None => {
                            let (o, key) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                            if let Value::Sym(_) = key {
                                linked.heat.note_symbol(self.pc - 1);
                            }
                            self.scoped(&[], |vm| vm.get_computed(&o, &key))?
                        }
                    };
                    seen!(&v);
                    if let Value::Obj(o) = &self.stack[n - 2]
                        && let Kind::Typed(t) = self.heap.kind(*o)
                    {
                        linked.heat.note_element(self.pc - 1, t.element);
                    }
                    if op == Op::GetIndex {
                        self.stack.truncate(n - 1);
                        self.stack[n - 2] = v;
                    } else {
                        let o = self.stack[n - 2].clone();
                        self.stack.truncate(n - 2);
                        self.push(v);
                        self.push(o);
                    }
                }
                Op::SetIndex => {
                    let n = self.stack.len();
                    if let Value::Obj(o) = &self.stack[n - 3]
                        && let Kind::Typed(t) = self.heap.kind(*o)
                    {
                        linked.heat.note_element(self.pc - 1, t.element);
                    }
                    if !self.set_element(n) {
                        let [o, key, v] = [3, 2, 1].map(|i| self.stack[n - i].clone());
                        let strict = linked.strict;
                        self.scoped(&[], |vm| {
                            if o.is_nullish() {
                                let what = vm.display(&o);
                                let name = vm.display(&key);
                                let m = format!("Cannot set properties of {what} (setting '{name}')");
                                return Err(vm.type_error(&m));
                            }
                            let key = vm.to_key(&key)?;
                            vm.assign(&o, key, v, strict)
                        })?;
                    }
                    let v = self.pop();
                    self.stack.truncate(n - 2);
                    self.stack[n - 3] = v;
                }
                Op::Delete => {
                    let (key, o) = (self.pop(), self.pop());
                    let strict = linked.strict;
                    let done = self.scoped(&[o.clone(), key.clone()], |vm| {
                        let o = vm.to_object(&o)?;
                        let key = vm.to_key(&key)?;
                        let done = vm.delete(o, key)?;
                        if !done && strict {
                            let name = vm.heap.atoms.text(key).to_text();
                            return Err(vm.type_error(&format!("Cannot delete property '{name}'")));
                        }
                        Ok(done)
                    })?;
                    self.push(Value::Bool(done));
                }
                Op::SuperBase => {
                    // `this home key → this prototype key`
                    let n = self.stack.len();
                    if let Value::Obj(h) = self.stack[n - 2] {
                        let p = self.scoped(&[], |vm| vm.get_proto(h))?;
                        self.stack[n - 2] = p.map_or(Value::Null, Value::Obj);
                    }
                }
                Op::ThrowReference => {
                    return Err(self.reference_error("Invalid reference"));
                }
                Op::BaseKey => {
                    let n = self.stack.len();
                    if !matches!(self.stack[n - 1], Value::Num(_) | Value::Str(_) | Value::Sym(_)) {
                        if self.stack[n - 2].is_nullish() {
                            let what = self.display(&self.stack[n - 2].clone());
                            return Err(self.type_error(&format!("Cannot read properties of {what}")));
                        }
                        let v = self.stack[n - 1].clone();
                        let key = self.scoped(std::slice::from_ref(&v), |vm| -> Res {
                            let key = vm.to_key(&v)?;
                            Ok(vm.key_value(key))
                        })?;
                        self.stack[n - 1] = key;
                    }
                }
                Op::Use(is_async) => {
                    let (list, v) = (self.pop(), self.pop());
                    self.scoped(&[list.clone(), v.clone()], |vm| -> Res<()> {
                        let method = vm.dispose_method(&v, is_async)?;
                        if let (Value::Obj(list), Some(m)) = (&list, method) {
                            vm.push_resource(*list, v.clone(), m);
                        }
                        Ok(())
                    })?;
                }
                Op::UseNext(t) => {
                    let list = self.pop();
                    let n = self.stack.len();
                    let mut failed = match &self.stack[n - 1] {
                        Value::Num(-1.0) => Some(self.stack[n - 2].clone()),
                        _ => None,
                    };
                    let next = self.scoped(std::slice::from_ref(&list), |vm| -> Res<_> {
                        let Value::Obj(list) = list else { return Ok(None) };
                        Ok(vm.dispose_next(list, &mut failed))
                    })?;
                    if let Some(e) = failed {
                        self.stack[n - 2] = e;
                        self.stack[n - 1] = Value::Num(-1.0);
                    }
                    match next {
                        Some(p) => self.push(p),
                        None => self.pc = t as usize,
                    }
                }
                Op::UseFailed => {
                    let e = self.pop();
                    let n = self.stack.len();
                    let mut failed = match &self.stack[n - 1] {
                        Value::Num(-1.0) => Some(self.stack[n - 2].clone()),
                        _ => None,
                    };
                    self.suppress(e, &mut failed);
                    self.stack[n - 2] = failed.unwrap_or_default();
                    self.stack[n - 1] = Value::Num(-1.0);
                }
                Op::CheckResult => {
                    if !matches!(self.top(), Value::Obj(_)) {
                        return Err(self.type_error("iterator.return() did not return an object"));
                    }
                }
                Op::GetSuper => {
                    let (key, home, this) = (self.pop(), self.pop(), self.pop());
                    let v = self.scoped(&[key.clone(), home.clone(), this.clone()], |vm| {
                        let Value::Obj(p) = home else { return Err(vm.type_error("super has no properties here")) };
                        let key = vm.to_key(&key)?;
                        vm.get_with(p, key, &this)
                    })?;
                    self.push(v);
                }
                Op::SetSuper => {
                    let (v, key, home, this) = (self.pop(), self.pop(), self.pop(), self.pop());
                    let strict = linked.strict;
                    self.scoped(&[v.clone(), key.clone(), home.clone(), this.clone()], |vm| {
                        let Value::Obj(p) = home else { return Err(vm.type_error("super has no properties here")) };
                        let key = vm.to_key(&key)?;
                        if !vm.set_with(p, key, v.clone(), &this)? && strict {
                            return Err(vm.type_error("Cannot assign to a read only property of super"));
                        }
                        Ok(())
                    })?;
                    self.push(v);
                }
                Op::GetPrivate => {
                    let (key, o) = (self.pop(), self.pop());
                    let v = self.scoped(std::slice::from_ref(&o), |vm| vm.get_private(&o, &key))?;
                    self.push(v);
                }
                Op::SetPrivate => {
                    let (v, key, o) = (self.pop(), self.pop(), self.pop());
                    self.scoped(&[o.clone(), v.clone()], |vm| vm.set_private(&o, &key, v.clone()))?;
                    self.push(v);
                }
                Op::AddPrivate => {
                    let (v, key) = (self.pop(), self.pop());
                    if let (Value::Obj(o), Value::Sym(key)) = (self.top().clone(), key) {
                        if self.heap.has(o, key) {
                            return Err(self.type_error("Cannot initialize a private field twice on the same object"));
                        }
                        self.heap.put(o, key, v, Flags::WRITABLE);
                    }
                }
                Op::AddPrivateMethod(kind) => {
                    let (f, key) = (self.pop(), self.pop());
                    if let (Value::Obj(o), Value::Sym(key)) = (self.top().clone(), key) {
                        let old = self.heap.find(o, key).map(|s| s.value);
                        let twice = match (&old, kind) {
                            (None, _) => false,
                            (Some(Value::Accessor(g, _)), crate::code::GETTER) => g.is_some(),
                            (Some(Value::Accessor(_, s)), crate::code::SETTER) => s.is_some(),
                            _ => true,
                        };
                        if twice {
                            return Err(self.type_error("Cannot initialize private methods twice on the same object"));
                        }
                        let own = f.as_obj().map(Fun::from);
                        let v = match (kind, old) {
                            (crate::code::METHOD, _) => f,
                            (crate::code::GETTER, Some(Value::Accessor(_, s))) => Value::Accessor(own, s),
                            (crate::code::GETTER, _) => Value::Accessor(own, None),
                            (_, Some(Value::Accessor(g, _))) => Value::Accessor(g, own),
                            (_, _) => Value::Accessor(None, own),
                        };
                        self.heap.put(o, key, v, Flags::NONE);
                    }
                }
                Op::HasPrivate => {
                    let (key, o) = (self.pop(), self.pop());
                    let (Value::Obj(o), Value::Sym(key)) = (o, key) else {
                        return Err(self.type_error("Cannot use 'in' operator to search for a private name"));
                    };
                    self.push(Value::Bool(self.heap.has(o, key)));
                }
                Op::NewPrivate(i) => {
                    let s = self.heap.atoms.private(Str::new(&linked.code.names[i as usize]));
                    self.push(Value::Sym(s));
                }

                // ---- Literals ----
                Op::NewObject(n) => {
                    let o = self.make_with(Proto::Object, || Kind::Ordinary);
                    self.heap.get_mut(o).slots.reserve_exact(n as usize);
                    self.push(Value::Obj(o));
                }
                Op::MakeObject(n, i) => self.make_object(&linked, n as usize, i),
                Op::TakeItems(n, t) => {
                    if !self.take_items(n as usize) {
                        self.pc = t as usize;
                    }
                }
                Op::Reverse(n) => {
                    let at = self.stack.len() - n as usize;
                    self.stack[at..].reverse();
                }
                Op::UnlessPlain(t) => {
                    if !self.lists_are_plain() {
                        self.pc = t as usize;
                    }
                }
                Op::NewArray(n) => {
                    let items = self.take_top(n as usize);
                    let a = self.make_with(Proto::Array, || Kind::Array(items));
                    self.push(Value::Obj(a));
                }
                Op::Append | Op::AppendHole => {
                    let v = if op == Op::Append { self.pop() } else { Value::Empty };
                    if let Value::Obj(a) = *self.top()
                        && let Kind::Array(items) = self.heap.kind_mut(a)
                    {
                        items.push(v);
                        self.heap.debt += size_of::<Value>();
                    }
                }
                Op::AppendAll => {
                    let v = self.pop();
                    let a = self.top().clone();
                    self.scoped(std::slice::from_ref(&v), |vm| {
                        vm.iterate(&v, |vm, v| {
                            if let Value::Obj(a) = a
                                && let Kind::Array(items) = vm.heap.kind_mut(a)
                            {
                                items.push(v);
                                vm.heap.debt += size_of::<Value>();
                            }
                            Ok(true)
                        })
                    })?;
                }
                Op::DefineProp(i) => {
                    let v = self.pop();
                    if let Value::Obj(o) = *self.top() {
                        self.define_cached(&linked, i, o, v)?;
                    }
                }
                Op::ToList => {
                    if let Value::Obj(l) = *self.top()
                        && self.is_plain_list(l)
                    {
                        continue;
                    }
                    let v = self.top().clone();
                    let list = self.scoped(&[], |vm| {
                        let mut items = Vec::new();
                        vm.iterate(&v, |vm, v| {
                            vm.temps.push(v.clone());
                            items.push(v);
                            Ok(true)
                        })?;
                        Res::Ok(vm.new_array(items))
                    })?;
                    self.pop();
                    self.push(Value::Obj(list));
                }
                Op::DefineIndex => {
                    let (v, key) = (self.pop(), self.pop());
                    let o = self.top().clone();
                    self.scoped(&[v.clone(), key.clone()], |vm| {
                        let key = vm.to_key(&key)?;
                        let Value::Obj(o) = o else { return Ok(()) };
                        vm.define_field(o, key, v)
                    })?;
                }
                Op::DefineMethod(kind, listed) => {
                    let (f, key) = (self.pop(), self.pop());
                    let o = self.top().clone();
                    self.scoped(&[f.clone(), key.clone()], |vm| {
                        let key = vm.to_key(&key)?;
                        let Value::Obj(o) = o else { return Ok(()) };
                        vm.make_method(&f, o);
                        let d = match kind {
                            crate::code::METHOD => Descriptor::data(f, Flags::HIDDEN.set(Flags::ENUMERABLE, listed)),
                            kind => {
                                let mut d = Descriptor::default();
                                (d.enumerable, d.configurable) = (Some(listed), Some(true));
                                let is_getter = kind == crate::code::GETTER;
                                *(if is_getter { &mut d.get } else { &mut d.set }) = Some(f.as_obj());
                                d
                            }
                        };
                        if !vm.define(o, key, &d)? {
                            return Err(vm.type_error("Cannot define a method with this name"));
                        }
                        Ok(())
                    })?;
                }
                Op::SetProto => {
                    let v = self.pop();
                    if let Value::Obj(o) = *self.top() {
                        match v {
                            Value::Obj(p) => self.heap.set_proto(o, Some(p)),
                            Value::Null => self.heap.set_proto(o, None),
                            _ => {}
                        }
                    }
                }
                Op::CopyProps => {
                    let v = self.pop();
                    if let (Value::Obj(o), false) = (self.top().clone(), v.is_nullish()) {
                        self.scoped(std::slice::from_ref(&v), |vm| vm.copy_props(o, &v, &[]))?;
                    }
                }
                Op::CopyRest => {
                    let list = self.pop();
                    let o = self.scoped(std::slice::from_ref(&list), |vm| {
                        let mut items = vm.array_items(&list);
                        let source = items.pop().unwrap_or_default();
                        let skip: Vec<Key> = items.iter().map(|v| vm.to_key(v)).collect::<Res<_>>()?;
                        let o = vm.plain_object();
                        vm.copy_props(o, &source, &skip)?;
                        Res::Ok(o)
                    })?;
                    self.push(Value::Obj(o));
                }
                Op::NameFunction(kind) => {
                    let n = self.stack.len();
                    let (key, f) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                    self.name_function(&f, &key, kind);
                }
                Op::RequireObject => {
                    if self.top().is_nullish() {
                        let what = self.display(self.top());
                        return Err(self.type_error(&format!("Cannot destructure '{what}' as it is {what}.")));
                    }
                }
                Op::Template(i) => {
                    let o = self.template(&linked, i);
                    self.push(Value::Obj(o));
                }
                Op::Regex(i) => {
                    let known = &linked.regexes[i as usize];
                    if known.get().is_none() {
                        let (body, flags) = &linked.code.regexes[i as usize];
                        let r = self.make_regexp(&Str::from_source(body), &Str::new(flags))?;
                        let _ = known.set(r);
                    }
                    let Some(r) = known.get().cloned() else { continue };
                    let r = self.regexp_object(r);
                    self.push(Value::Obj(r));
                }
                Op::Concat(count) => {
                    let parts = self.stack.split_off(self.stack.len() - count as usize);
                    let s = self.scoped(&parts, |vm| {
                        let mut out = Str::default();
                        for p in &parts {
                            let s = match p {
                                Value::Obj(_) => {
                                    let p = vm.to_primitive(p, "string")?;
                                    vm.to_str(&p)?
                                }
                                p => vm.to_str(p)?,
                            };
                            out = vm.concat(&out, &s)?;
                        }
                        Res::Ok(out)
                    })?;
                    self.push(Value::Str(s));
                }

                // ---- Operators ----
                Op::Add => arithmetic!(a, b, a + b, Vm::add),
                Op::Sub => arithmetic!(a, b, a - b, |vm: &mut Vm, a, b| vm.math(op, a, b)),
                Op::Mul => arithmetic!(a, b, a * b, |vm: &mut Vm, a, b| vm.math(op, a, b)),
                Op::Div => arithmetic!(a, b, a / b, |vm: &mut Vm, a, b| vm.math(op, a, b)),
                Op::Rem | Op::Exp | Op::BitAnd | Op::BitOr | Op::BitXor | Op::Shl | Op::Shr | Op::UShr => {
                    arithmetic!(a, b, number_math(op, a, b), |vm: &mut Vm, a, b| vm.math(op, a, b));
                }
                Op::Lt => comparison!(a, b, a < b),
                Op::Le => comparison!(a, b, a <= b),
                Op::Gt => comparison!(a, b, a > b),
                Op::Ge => comparison!(a, b, a >= b),
                Op::StrictEq | Op::StrictNe => {
                    let (b, a) = (self.pop(), self.pop());
                    self.push(Value::Bool(a.strict_eq(&b) == (op == Op::StrictEq)));
                }
                Op::Eq | Op::Ne => {
                    let (b, a) = (self.pop(), self.pop());
                    let same = self.scoped(&[a.clone(), b.clone()], |vm| vm.loose_eq(&a, &b))?;
                    self.push(Value::Bool(same == (op == Op::Eq)));
                }
                Op::In => {
                    let (o, key) = (self.pop(), self.pop());
                    let Value::Obj(target) = o else {
                        let what = self.display(&o);
                        return Err(self.type_error(&format!("Cannot use 'in' operator to search in {what}")));
                    };
                    let found = self.scoped(&[o, key.clone()], |vm| {
                        let key = vm.to_key(&key)?;
                        vm.has(target, key)
                    })?;
                    self.push(Value::Bool(found));
                }
                Op::Instanceof => {
                    let (f, o) = (self.pop(), self.pop());
                    if let Some(yes) = self.quick_instance_of(&o, &f) {
                        self.push(Value::Bool(yes));
                        continue;
                    }
                    let yes = self.scoped(&[f.clone(), o.clone()], |vm| vm.instance_of(&o, &f))?;
                    self.push(Value::Bool(yes));
                }
                Op::Neg => {
                    if !matches!(self.top(), Value::Num(_)) {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                    }
                    let v = self.pop();
                    let v = match self.scoped(std::slice::from_ref(&v), |vm| vm.to_numeric(&v))? {
                        Value::BigInt(b) => Value::BigInt(Rc::new(b.neg())),
                        Value::Num(n) => Value::Num(-n),
                        v => v,
                    };
                    self.push(v);
                }
                Op::ToNumeric => {
                    if !matches!(self.top(), Value::Num(_)) {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                        let v = self.pop();
                        let v = self.scoped(std::slice::from_ref(&v), |vm| vm.to_numeric(&v))?;
                        self.push(v);
                    }
                }
                Op::ToNumber => {
                    if !matches!(self.top(), Value::Num(_)) {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                    }
                    let v = self.pop();
                    let n = self.scoped(std::slice::from_ref(&v), |vm| vm.to_number(&v))?;
                    self.push(Value::Num(n));
                }
                Op::ToKey => {
                    if !matches!(self.top(), Value::Str(_) | Value::Num(_) | Value::Sym(_)) {
                        let v = self.pop();
                        let key = self.scoped(std::slice::from_ref(&v), |vm| vm.to_key(&v))?;
                        let v = self.key_value(key);
                        self.push(v);
                    }
                }
                Op::Not => {
                    let v = !self.pop().truthy();
                    self.push(Value::Bool(v));
                }
                Op::BitNot => {
                    if !matches!(self.top(), Value::Num(_)) {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                    }
                    let v = self.pop();
                    let v = match self.scoped(std::slice::from_ref(&v), |vm| vm.to_numeric(&v))? {
                        Value::BigInt(b) => {
                            Value::BigInt(Rc::new(b.neg().sub(&BigInt::from_i64(1)).unwrap_or_default()))
                        }
                        Value::Num(n) => Value::Num(f64::from(!crate::convert::to_int32(n))),
                        v => v,
                    };
                    self.push(v);
                }
                Op::Typeof => {
                    let v = self.pop();
                    let s = self.type_name(&v);
                    self.push(s);
                }
                Op::Step(d) => match self.stack.last_mut() {
                    Some(Value::Num(n)) => *n += f64::from(d),
                    Some(Value::BigInt(b)) => {
                        linked.heat.note(self.pc - 1, seen::OTHER);
                        if let Some(v) = b.add(&BigInt::from_i64(i64::from(d))) {
                            *b = Rc::new(v);
                        }
                    }
                    _ => {}
                },

                // ---- Jumps ----
                Op::Jump(t) => self.pc = t as usize,
                Op::Choose(i) => {
                    let choice = &linked.code.choices[i as usize];
                    let place = self.stack.last().map_or(0, |v| choice.find(v));
                    self.pc = choice.targets[place as usize] as usize;
                }
                Op::Loop(t) => {
                    self.pc = t as usize;
                    self.tick()?;
                    machine!();
                }
                Op::JumpIfFalse(t) => {
                    if !self.pop().truthy() {
                        self.pc = t as usize;
                    }
                }
                Op::JumpIfTrue(t) => {
                    if self.pop().truthy() {
                        self.pc = t as usize;
                    }
                }
                Op::AndJump(t) | Op::OrJump(t) | Op::NullishJump(t) | Op::JumpIfDefined(t) => {
                    let v = self.top();
                    let jump = match op {
                        Op::AndJump(_) => !v.truthy(),
                        Op::OrJump(_) => v.truthy(),
                        Op::NullishJump(_) => !v.is_nullish(),
                        _ => !v.is_undefined(),
                    };
                    if jump {
                        self.pc = t as usize;
                    } else {
                        self.pop();
                    }
                }
                Op::JumpIfNullish(t) => {
                    if self.top().is_nullish() {
                        self.pop();
                        self.pc = t as usize;
                    }
                }
                Op::JumpIfNoFunction(t) => {
                    let n = self.stack.len();
                    if self.stack[n - 2].is_nullish() {
                        self.stack.truncate(n - 2);
                        self.pc = t as usize;
                    }
                }

                // ---- Calls ----
                Op::Call(argc) => {
                    crowded!();
                    let at = self.stack.len() - argc as usize - 2;
                    if !matches!(self.stack[at], Value::Obj(o) if self.heap.kind(o).is_callable()) {
                        return Err(self.not_callable(&linked, at));
                    }
                    if let Value::Obj(f) = self.stack[at] {
                        if linked.is_warm.get() && linked.heat.note_call(self.pc - 1, f, &self.heap) {
                            self.heap.keep(f);
                        }
                        if !ONCE
                            && let Kind::Function(c) = self.heap.kind(f)
                            && let Some(l) = c.linked()
                            && l.simple
                            && l.realm == self.realm
                        {
                            self.enter_simple(f, l, at, argc as usize, None)?;
                            reload!();
                            machine!();
                            continue;
                        }
                    }
                    match self.begin_call(argc as usize, None)? {
                        Some(v) => {
                            seen!(&v);
                            self.push(v);
                        }
                        None => {
                            reload!();
                            if self.pc == 0 {
                                machine!();
                            }
                        }
                    }
                }
                Op::CallSpread => {
                    let args = self.pop();
                    let args = self.array_items(&args);
                    let argc = args.len();
                    self.stack.extend(args);
                    let at = self.stack.len() - argc - 2;
                    if !matches!(self.stack[at], Value::Obj(o) if self.heap.kind(o).is_callable()) {
                        return Err(self.not_callable(&linked, at));
                    }
                    match self.begin_call(argc, None)? {
                        Some(v) => self.push(v),
                        None => reload!(),
                    }
                }
                Op::New(_) | Op::NewSpread => {
                    let argc = match op {
                        Op::New(n) => n as usize,
                        _ => {
                            let args = self.pop();
                            let args = self.array_items(&args);
                            let n = args.len();
                            self.stack.extend(args);
                            n
                        }
                    };
                    let at = self.stack.len() - argc - 1;
                    let f = self.stack[at].clone();
                    if !self.is_constructor(&f) {
                        let what = self.callee_name(&linked, &f);
                        return Err(self.type_error(&format!("{what} is not a constructor")));
                    }
                    if let Value::Obj(f) = &f
                        && linked.heat.note_call(self.pc - 1, *f, &self.heap)
                    {
                        self.heap.keep(*f);
                    }
                    self.stack.insert(at + 1, Value::Empty);
                    linked.heat.note(self.pc - 1, seen::OBJ);
                    match self.begin_call(argc, f.as_obj())? {
                        Some(v) => self.push(v),
                        None => {
                            reload!();
                            if self.pc == 0 {
                                machine!();
                            }
                        }
                    }
                }
                Op::SuperCall(_) | Op::SuperCallSpread => {
                    let argc = match op {
                        Op::SuperCall(n) => n as usize,
                        _ => {
                            let a = self.pop();
                            let items = self.array_items(&a);
                            let n = items.len();
                            self.stack.extend(items);
                            n
                        }
                    };
                    // The function and `new.target` give way to the parent
                    // and the new object.
                    let at = self.stack.len() - argc - 2;
                    let parent = self.stack[at].as_obj().and_then(|f| self.heap.proto(f));
                    let parent = parent.map_or(Value::Null, Value::Obj);
                    let target = std::mem::replace(&mut self.stack[at + 1], Value::Empty).as_obj();
                    let Some(target) = target.filter(|_| self.is_constructor(&parent)) else {
                        return Err(self.type_error("Super constructor is not a constructor"));
                    };
                    self.stack[at] = parent;
                    let this = self.call_super(at, argc, target)?;
                    self.stack.truncate(at);
                    self.push(this);
                }
                Op::InitFields | Op::InitThis => {
                    let (f, this) = match op {
                        Op::InitFields => (self.pop(), self.top().clone()),
                        _ => (self.special(Special::Function), self.special(Special::This)),
                    };
                    if let Value::Obj(f) = f
                        && let Kind::Function(c) = self.heap.kind(f)
                        && let Some(init) = c.fields()
                    {
                        self.scoped(&[], |vm| vm.call(&Value::Obj(init), this, &[]))?;
                    }
                    self.push(Value::Undefined);
                }
                Op::Return | Op::ReturnUndefined => {
                    let v = if op == Op::Return { self.pop() } else { Value::Undefined };
                    finish!(v);
                }
                Op::Throw => return Err(self.pop()),
                Op::ThrowConst(i) => {
                    let name = &linked.code.names[i as usize];
                    return Err(self.type_error(&format!("Assignment to constant variable '{name}'.")));
                }

                // ---- Functions and classes ----
                Op::Closure(i) => {
                    let f = self.make_closure(&linked, i);
                    self.push(Value::Obj(f));
                }
                Op::Class(i, derived) => {
                    let parent = self.pop();
                    let (c, p) =
                        self.scoped(std::slice::from_ref(&parent), |vm| vm.make_class(&linked, i, derived, &parent))?;
                    self.push(Value::Obj(c));
                    self.push(Value::Obj(p));
                }
                Op::SetFields => {
                    let f = self.pop();
                    let n = self.stack.len();
                    if let (Value::Obj(c), Value::Obj(p)) = (self.stack[n - 2].clone(), self.stack[n - 1].clone()) {
                        self.make_method(&f, p);
                        if let Kind::Function(c) = self.heap.kind_mut(c) {
                            c.extra = f.as_obj().map_or(Extra::None, Extra::Fields);
                        }
                    }
                }

                // ---- Iterating ----
                Op::GetIterator | Op::GetAsyncIterator => {
                    let v = self.pop();
                    let is_async = op == Op::GetAsyncIterator;
                    let (i, next) = self.scoped(std::slice::from_ref(&v), |vm| vm.get_iterator(&v, is_async))?;
                    self.push(i);
                    self.push(next);
                }
                Op::Iterate => {
                    let v = self.top().clone();
                    if let Value::Obj(o) = v
                        && self.is_plain_list(o)
                    {
                        seen!(&Value::Num(0.0));
                        self.push(Value::Num(0.0));
                        continue;
                    }
                    linked.heat.note(self.pc - 1, seen::OTHER);
                    let (i, next) = self.scoped(&[], |vm| vm.get_iterator(&v, false))?;
                    self.pop();
                    self.push(i);
                    self.push(next);
                }
                Op::IterNext(_) | Op::IterStep => {
                    let n = self.stack.len();
                    if !matches!(self.stack[n - 1], Value::Num(_)) {
                        linked.heat.note(self.pc - 1, seen::TYPED);
                    }
                    let step = match self.array_step(n) {
                        Some(s) => s,
                        None if self.stack[n - 1].is_undefined() => None,
                        None => {
                            linked.heat.note(self.pc - 1, seen::TYPED);
                            let r = self.scoped(&[], |vm| vm.pair_step(n));
                            if r.is_err() {
                                // A broken iterator is not closed.
                                self.stack[n - 1] = Value::Undefined;
                            }
                            r?
                        }
                    };
                    match (step, op) {
                        (Some(v), _) => {
                            seen!(&v);
                            self.push(v);
                        }
                        (None, Op::IterNext(t)) => {
                            self.stack[n - 1] = Value::Undefined;
                            self.pc = t as usize;
                        }
                        (None, _) => {
                            linked.heat.note(self.pc - 1, seen::TYPED);
                            self.stack[n - 1] = Value::Undefined;
                            self.push(Value::Undefined);
                        }
                    }
                }
                Op::IterRest => {
                    let n = self.stack.len();
                    let a = self.scoped(&[], |vm| {
                        let a = vm.new_array(Vec::new());
                        while !vm.stack[n - 1].is_undefined()
                            && let Some(v) = vm.pair_step(n)?
                        {
                            if let Kind::Array(items) = vm.heap.kind_mut(a) {
                                items.push(v);
                            }
                        }
                        Res::Ok(a)
                    });
                    self.stack[n - 1] = Value::Undefined;
                    self.push(Value::Obj(a?));
                }
                Op::IterClose => {
                    let (next, i) = (self.pop(), self.pop());
                    if !next.is_undefined() {
                        self.scoped(std::slice::from_ref(&i), |vm| vm.close_pair(&i, &next))?;
                    }
                }
                Op::IterCloseUnder => {
                    let (v, next, i) = (self.pop(), self.pop(), self.pop());
                    if !next.is_undefined() {
                        self.scoped(&[i.clone(), v.clone()], |vm| vm.close_pair(&i, &next))?;
                    }
                    self.push(v);
                }
                Op::IterCloseQuiet => {
                    let (v, next, i) = (self.pop(), self.pop(), self.pop());
                    if !next.is_undefined() && !self.terminated {
                        let _ = self.scoped(&[i.clone(), v.clone()], |vm| vm.close_pair(&i, &next));
                    }
                    self.push(v);
                }
                Op::IterCall => {
                    let n = self.stack.len();
                    let (i, next) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                    let r = self.scoped(&[], |vm| vm.call(&next, i, &[]))?;
                    self.push(r);
                }
                Op::IterResult(t) => {
                    let r = self.pop();
                    let step = self.scoped(std::slice::from_ref(&r), |vm| vm.read_step(&r))?;
                    match step {
                        Some(v) => self.push(v),
                        None => self.pc = t as usize,
                    }
                }
                Op::AsyncIterClose(t) => {
                    let n = self.stack.len();
                    let (i, next) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                    let mut r = None;
                    if !next.is_undefined() {
                        r = self.scoped(&[], |vm| {
                            let f = vm.get_v(&i, k::RETURN)?;
                            if f.is_nullish() { Ok(None) } else { vm.call(&f, i, &[]).map(Some) }
                        })?;
                    }
                    if r.is_none() {
                        self.pc = t as usize;
                    }
                    self.push(r.unwrap_or_default());
                }
                Op::ForInStart => {
                    let v = self.pop();
                    let names = self.scoped(std::slice::from_ref(&v), |vm| vm.for_in(&v))?;
                    self.push(names);
                }
                Op::ForInNext(t) => {
                    let names = self.top().clone();
                    match self.scoped(&[], |vm| vm.for_in_next(&names))? {
                        Some(name) => self.push(name),
                        None => self.pc = t as usize,
                    }
                }
                Op::EndFinally(table) => {
                    let (kind, v) = (self.pop(), self.pop());
                    let kind = if let Value::Num(n) = kind { n as i32 } else { 0 };
                    match kind {
                        -1 => return Err(v),
                        0 => {}
                        n => {
                            self.push(v);
                            self.pc = linked.code.exits[table as usize][n as usize - 1] as usize;
                        }
                    }
                }

                // ---- Stopping in the middle ----
                Op::FindProto => {
                    let frame = self.frames.last().map(|f| (f.generator, f.function));
                    if let Some((Some(g), f)) = frame {
                        let p = match self.scoped(&[], |vm| vm.get(f, k::PROTOTYPE))? {
                            Value::Obj(p) => p,
                            _ if linked.code.is_async => self.proto(Proto::AsyncGenerator),
                            _ => self.proto(Proto::Generator),
                        };
                        self.heap.set_proto(g, Some(p));
                    }
                }
                Op::ModuleReady => {
                    self.ready = self.frames.last().and_then(|f| f.generator);
                    self.suspend(GeneratorState::Suspended, true);
                    self.stopped = Stop::Ready;
                    return Ok(Value::Undefined);
                }
                Op::InitialYield => {
                    self.suspend(GeneratorState::Start, false);
                    self.stopped = Stop::Yield;
                    return Ok(Value::Undefined);
                }
                Op::Yield | Op::YieldResult => {
                    let v = self.pop();
                    self.suspend(GeneratorState::Suspended, false);
                    self.stopped = if op == Op::Yield { Stop::Yield } else { Stop::Result };
                    return Ok(v);
                }
                Op::Await => {
                    let v = self.pop();
                    self.suspend(GeneratorState::Suspended, true);
                    self.stopped = Stop::Await;
                    return Ok(v);
                }
                Op::Resume(t) => {
                    let mode = self.pop();
                    match mode {
                        Value::Num(1.0) => return Err(self.pop()),
                        Value::Num(2.0) => {}
                        _ => self.pc = t as usize,
                    }
                }
                Op::DelegateCall => {
                    let n = self.stack.len();
                    let [i, next, v, mode] = [4, 3, 2, 1].map(|x| self.stack[n - x].clone());
                    let r = self.scoped(&[], |vm| vm.delegate(&i, &next, &v, &mode))?;
                    if r.is_empty() {
                        // The inner iterator cannot return: do it here.
                        self.stack[n - 1] = Value::Num(3.0);
                    } else {
                        self.stack[n - 2] = r;
                    }
                }
                Op::DelegateResult(t) => {
                    let (mode, r) = (self.pop(), self.pop());
                    if matches!(mode, Value::Num(3.0)) {
                        self.push(r);
                        self.push(Value::Bool(true));
                        continue;
                    }
                    let step = self.scoped(std::slice::from_ref(&r), |vm| {
                        if !matches!(r, Value::Obj(_)) {
                            return Err(vm.type_error("Iterator result is not an object"));
                        }
                        let done = vm.get_v(&r, k::DONE)?.truthy();
                        if !done && !linked.code.is_async {
                            return Ok((r.clone(), false));
                        }
                        Ok((vm.get_v(&r, k::VALUE)?, done))
                    })?;
                    self.push(step.0);
                    if step.1 {
                        self.push(Value::Bool(matches!(mode, Value::Num(2.0))));
                    } else {
                        self.pc = t as usize;
                    }
                }
                Op::Import => {
                    let (options, v) = (self.pop(), self.pop());
                    let p = self
                        .scoped(&[v.clone(), options.clone()], |vm| vm.import_dynamic(&v, &options, linked.module))?;
                    self.push(p);
                }
                Op::ImportMeta => {
                    let m = self.scoped(&[], |vm| vm.import_meta(linked.module));
                    self.push(m);
                }
            }
        }
    }

    pub(crate) fn special(&mut self, s: Special) -> Value {
        let Some(f) = self.frames.last() else { return Value::Undefined };
        match s {
            Special::This => self.stack[self.base - 1].clone(),
            Special::Function => Value::Obj(f.function),
            Special::NewTarget => f.new_target.map_or(Value::Undefined, Value::Obj),
            Special::Home => match self.heap.kind(f.function) {
                Kind::Function(c) => c.home.map_or(Value::Undefined, Value::Obj),
                _ => Value::Undefined,
            },
            Special::Arguments => {
                // Only the start of a function asks for them.
                let args = self.frames.last_mut().and_then(|f| f.args.take()).unwrap_or_default();
                let Some(f) = self.frames.last() else { return Value::Undefined };
                let (function, strict) = (f.function, f.code.code.strict || f.code.code.odd_params);
                self.new_arguments(args.into(), function, strict)
            }
        }
    }

    /// An argument of the running function, if only looking tells which one.
    pub(crate) fn args_item(&self, key: &Value) -> Option<&Value> {
        const NOTHING: &Value = &Value::Undefined;
        let Value::Num(n) = key else { return None };
        let i = *n as usize;
        if i as f64 != *n {
            return None;
        }
        let all = self.frames.last()?.args.as_deref()?;
        all.get(i).or_else(|| (!self.indexed_protos && i < 1 << 30).then_some(NOTHING))
    }

    pub(crate) fn prologue(&mut self, code: &Code) {
        for (s, slot) in &code.specials {
            let v = self.special(*s);
            let at = self.base + *slot as usize;
            self.stack[at] = v;
        }
        if let Some(info) = &code.module {
            let module = self.frames.last().and_then(|f| f.code.module);
            let cells = module.map(|m| self.modules[m as usize].cells.clone()).unwrap_or_default();
            for s in &info.lexicals {
                let at = self.base + *s as usize;
                self.stack[at] = Value::Empty;
            }
            for (slot, c) in cells {
                let at = self.base + slot as usize;
                self.stack[at] = Value::Cell(c);
            }
        }
        for slot in &code.boxed {
            let at = self.base + *slot as usize;
            if matches!(self.stack[at], Value::Cell(_)) {
                continue;
            }
            let v = std::mem::take(&mut self.stack[at]);
            let c = self.heap.new_cell(v);
            self.stack[at] = Value::Cell(c);
        }
        if !code.mapped.is_empty() {
            self.map_arguments(code);
        }
    }

    /// `arguments[0]` and the first parameter become the same variable.
    fn map_arguments(&mut self, code: &Code) {
        let Some((_, slot)) = code.specials.iter().find(|s| s.0 == Special::Arguments) else { return };
        let v = match self.local(*slot) {
            Value::Cell(c) => self.heap.cell(*c).clone(),
            v => v.clone(),
        };
        let Value::Obj(o) = v else { return };
        for i in &code.mapped {
            let c = self.local(*i).clone();
            if let (Kind::Arguments(items), Value::Cell(_)) = (self.heap.kind_mut(o), &c)
                && let Some(item) = items.get_mut(*i as usize)
            {
                *item = c;
            }
        }
    }

    /// What a constructor of a derived class returns, from what is on top.
    pub(crate) fn return_this(&mut self) -> Res<()> {
        let v = self.pop();
        let v = match v {
            Value::Obj(_) => v,
            v => {
                let Some(linked) = self.frames.last().map(|f| f.code) else { return Ok(()) };
                self.constructed(&linked.code, &v)?
            }
        };
        self.push(v);
        Ok(())
    }

    /// The result of `new` when the constructor did not return an object.
    fn constructed(&mut self, code: &Code, v: &Value) -> Res {
        if code.kind != FunctionKind::DerivedConstructor {
            return Ok(self.stack[self.base - 1].clone());
        }
        if !v.is_undefined() {
            return Err(self.type_error("Derived constructors may only return object or undefined"));
        }
        // `this` has the place after the parameters.
        let this = match self.local(code.params) {
            Value::Cell(c) => self.heap.cell(*c).clone(),
            v => v.clone(),
        };
        if this.is_empty() { Err(self.not_ready("this")) } else { Ok(this) }
    }

    pub(crate) fn make_closure(&mut self, linked: &Linked, i: u32) -> Obj {
        let i = i as usize;
        let child = match linked.children[i].get() {
            Some(c) => c,
            None => {
                let c = self.link(&linked.code.children[i], linked.module);
                linked.children[i].get_or_init(|| c)
            }
        };
        let code = &child.code;
        let f = Closure::new(child.clone(), code.captures.len(), |i| match code.captures[i] {
            Capture::Local(s) => self.local_cell(s),
            Capture::Up(u) => self.upper_cell(u),
        });
        self.function_of(f)
    }

    fn make_class(&mut self, linked: &Linked, i: u32, derived: bool, parent: &Value) -> Res<(Obj, Obj)> {
        let (mut from, mut from_proto) = (self.proto(Proto::Function), Some(self.proto(Proto::Object)));
        if derived {
            match parent {
                Value::Null => from_proto = None,
                Value::Obj(p) if self.is_constructor(parent) => {
                    from = *p;
                    from_proto = match self.get(*p, k::PROTOTYPE)? {
                        Value::Obj(o) => Some(o),
                        Value::Null => None,
                        v if v.is_all() => Some(self.all_object()),
                        _ => return Err(self.type_error("Class extends value does not have valid prototype property")),
                    };
                }
                v => {
                    let what = self.display(v);
                    return Err(self.type_error(&format!("Class extends value {what} is not a constructor or null")));
                }
            }
        }
        let proto = self.alloc(from_proto, Kind::Ordinary);
        let c = self.make_closure(linked, i);
        self.temps.push(Value::Obj(c));
        self.heap.get_mut(c).lazy = false;
        self.heap.make_unique(c);
        self.heap.make_unique(proto);
        self.heap.set_proto(c, Some(from));
        let code = match self.heap.kind(c) {
            Kind::Function(f) => f.code.code.clone(),
            _ => return Err(self.type_error("not a class")),
        };
        self.heap.put(c, k::LENGTH, Value::Num(f64::from(code.length)), Flags::CONFIGURABLE);
        {
            self.heap.put(c, k::NAME, Value::str(&code.name), Flags::CONFIGURABLE);
        }
        self.heap.put(c, k::PROTOTYPE, Value::Obj(proto), Flags::NONE);
        self.heap.put(proto, k::CONSTRUCTOR, Value::Obj(c), Flags::HIDDEN);
        self.make_method(&Value::Obj(c), proto);
        Ok((c, proto))
    }

    pub(crate) fn make_method(&mut self, f: &Value, home: Obj) {
        if let Value::Obj(f) = f
            && let Kind::Function(c) = self.heap.kind_mut(*f)
        {
            c.home = Some(home);
        }
    }

    pub(crate) fn name_function(&mut self, f: &Value, key: &Value, kind: u8) {
        let Value::Obj(f) = f else { return };
        let name = match key {
            Value::Sym(s) => {
                let text = self.heap.atoms.text(*s);
                match self.heap.atoms.kind(*s) {
                    crate::value::AtomKind::Private => Str::new("#").concat(&text),
                    _ if text.is_empty() => text,
                    _ => Str::new("[").concat(&text).concat(&Str::new("]")),
                }
            }
            Value::Str(s) => s.clone(),
            v => Str::new(&self.display(v)),
        };
        let name = match kind {
            crate::code::GETTER => Str::new("get ").concat(&name),
            crate::code::SETTER => Str::new("set ").concat(&name),
            _ => name,
        };
        self.materialize(*f);
        let has_own = self.heap.find(*f, k::NAME).is_some_and(|s| !matches!(&s.value, Value::Str(s) if s.is_empty()));
        if !has_own {
            self.heap.put(*f, k::NAME, Value::Str(name), Flags::CONFIGURABLE);
        }
    }

    fn template(&mut self, linked: &Linked, i: u32) -> Obj {
        if let Some((_, o)) = linked.templates.borrow().iter().find(|t| t.0 == i) {
            return *o;
        }
        let quasis = &linked.code.templates[i as usize];
        let cooked = quasis.iter().map(|q| q.0.as_ref().map_or(Value::Undefined, |u| Value::Str(Str::from_units(u))));
        let raw = quasis.iter().map(|q| Value::Str(Str::from_units(&q.1)));
        let (cooked, raw) = (cooked.collect(), raw.collect());
        let o = self.scoped(&[], |vm| {
            let raw = vm.new_array(raw);
            vm.heap.restrict(raw, true);
            let o = vm.new_array(cooked);
            vm.heap.put(o, k::RAW, Value::Obj(raw), Flags::NONE);
            vm.heap.restrict(o, true);
            o
        });
        linked.templates.borrow_mut().push((i, o));
        self.heap.keep(o);
        o
    }

    /// What the code calls that is not a function.
    fn callee_name(&mut self, linked: &Linked, v: &Value) -> String {
        let code = &linked.code;
        let pos = code.position(self.pc.saturating_sub(1)) as usize;
        let text = code.source.around(pos.saturating_sub(400), pos);
        let before = text.get(..pos).unwrap_or_default();
        let is_part = |c: char| crate::unicode::is_name_part(c) || c == '.' || c == '#';
        let word: String = before.chars().rev().take_while(|c| is_part(*c)).take(80).collect();
        let word: String = word.chars().rev().collect();
        if word.is_empty() || word.starts_with('.') { self.display(v) } else { word }
    }

    fn not_callable(&mut self, linked: &Linked, at: usize) -> Value {
        let f = self.stack[at].clone();
        let what = self.callee_name(linked, &f);
        self.type_error(&format!("{what} is not a function"))
    }

    // ---- Operators on anything but two numbers ----

    pub fn concat(&mut self, a: &Str, b: &Str) -> Res<Str> {
        if a.len() + b.len() > MAX_STRING {
            return Err(self.range_error("Invalid string length"));
        }
        self.heap.debt += 24 + b.len();
        Ok(a.concat(b))
    }

    fn add(&mut self, a: Value, b: Value) -> Res {
        if let (Value::Str(a), Value::Str(b)) = (&a, &b) {
            return Ok(Value::Str(self.concat(a, b)?));
        }
        let (a, b) = (self.to_primitive(&a, "default")?, self.to_primitive(&b, "default")?);
        if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
            let (a, b) = (self.to_str(&a)?, self.to_str(&b)?);
            return Ok(Value::Str(self.concat(&a, &b)?));
        }
        self.math(Op::Add, a, b)
    }

    fn math(&mut self, op: Op, a: Value, b: Value) -> Res {
        let a = self.to_numeric(&a)?;
        let b = self.to_numeric(&b)?;
        match (&a, &b) {
            (Value::Num(a), Value::Num(b)) => Ok(Value::Num(number_math(op, *a, *b))),
            (Value::BigInt(a), Value::BigInt(b)) => {
                let shift = |b: &BigInt| b.to_f64().clamp(-1e12, 1e12) as i64;
                let r = match op {
                    Op::Add => a.add(b),
                    Op::Sub => a.sub(b),
                    Op::Mul => a.mul(b),
                    Op::Div | Op::Rem => match a.div_rem(b) {
                        Some((q, r)) => Some(if op == Op::Div { q } else { r }),
                        None => return Err(self.range_error("Division by zero")),
                    },
                    Op::Exp if b.is_negative() => return Err(self.range_error("Exponent must be non-negative")),
                    Op::Exp => u32::try_from(b.low_u64()).ok().and_then(|e| a.pow(e)),
                    Op::BitAnd => Some(a.bits(b, |a, b| a & b)),
                    Op::BitOr => Some(a.bits(b, |a, b| a | b)),
                    Op::BitXor => Some(a.bits(b, |a, b| a ^ b)),
                    Op::Shl => a.shift(shift(b)),
                    Op::Shr => a.shift(-shift(b)),
                    _ => return Err(self.type_error("BigInts have no unsigned right shift, use >> instead")),
                };
                match r {
                    Some(r) => Ok(Value::BigInt(Rc::new(r))),
                    None => Err(self.range_error("Maximum BigInt size exceeded")),
                }
            }
            _ => Err(self.type_error("Cannot mix BigInt and other types, use explicit conversions")),
        }
    }

    fn compare(&mut self, op: Op, a: Value, b: Value) -> Res {
        use std::cmp::Ordering;
        let (a, b) = (self.to_primitive(&a, "number")?, self.to_primitive(&b, "number")?);
        let order = match (&a, &b) {
            (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
            (Value::BigInt(a), Value::BigInt(b)) => Some(a.cmp(b)),
            (Value::BigInt(a), Value::Str(b)) => BigInt::from_text(b).map(|b| (**a).cmp(&b)),
            (Value::Str(a), Value::BigInt(b)) => BigInt::from_text(a).map(|a| a.cmp(b)),
            (Value::BigInt(x), o) => {
                let n = self.to_number(o)?;
                compare_big(x, n)
            }
            (o, Value::BigInt(x)) => {
                let n = self.to_number(o)?;
                compare_big(x, n).map(Ordering::reverse)
            }
            _ => self.to_number(&a)?.partial_cmp(&self.to_number(&b)?),
        };
        Ok(Value::Bool(match op {
            Op::Lt => order == Some(Ordering::Less),
            Op::Gt => order == Some(Ordering::Greater),
            Op::Le => matches!(order, Some(Ordering::Less | Ordering::Equal)),
            _ => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
        }))
    }

    /// `==`
    pub fn loose_eq(&mut self, a: &Value, b: &Value) -> Res<bool> {
        Ok(match (a, b) {
            (a, b) if a.is_nullish() && b.is_nullish() => true,
            (a, b) if a.is_nullish() || b.is_nullish() => a.is_all() || b.is_all(),
            (Value::Obj(_), Value::Obj(_)) => a.strict_eq(b),
            (Value::Obj(_), _) => {
                let a = self.to_primitive(a, "default")?;
                return self.loose_eq(&a, b);
            }
            (_, Value::Obj(_)) => {
                let b = self.to_primitive(b, "default")?;
                return self.loose_eq(a, &b);
            }
            (Value::Num(_), Value::Num(_))
            | (Value::Str(_), Value::Str(_))
            | (Value::Bool(_), Value::Bool(_))
            | (Value::BigInt(_), Value::BigInt(_)) => a.strict_eq(b),
            (Value::Sym(_), _) | (_, Value::Sym(_)) => a.strict_eq(b),
            (Value::BigInt(x), Value::Str(s)) | (Value::Str(s), Value::BigInt(x)) => {
                BigInt::from_text(s).is_some_and(|b| **x == b)
            }
            (Value::BigInt(x), o) | (o, Value::BigInt(x)) => {
                let n = self.to_number(o)?;
                compare_big(x, n) == Some(std::cmp::Ordering::Equal)
            }
            _ => self.to_number(a)? == self.to_number(b)?,
        })
    }

    pub fn type_of(&self, v: &Value) -> &'static str {
        match v {
            v if v.is_all() => "undefined",
            Value::Undefined | Value::Empty | Value::Accessor(..) | Value::Cell(_) => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Sym(_) => "symbol",
            Value::BigInt(_) => "bigint",
            Value::Obj(o) if self.heap.kind(*o).is_callable() => "function",
            Value::Obj(_) => "object",
        }
    }

    /// The same as a value. Texts like these are compared all the time, so
    /// they are the ones that constants in the source are as well.
    pub fn type_name(&mut self, v: &Value) -> Value {
        let s = self.type_of(v);
        let i = TYPES.iter().position(|t| *t == s).unwrap_or(0);
        if self.type_names.is_empty() {
            self.type_names = TYPES
                .iter()
                .map(|t| {
                    let k = self.heap.key(t);
                    self.heap.atoms.pin(k);
                    self.heap.atoms.text(k)
                })
                .collect();
        }
        Value::Str(self.type_names[i].clone())
    }

    /// `instanceof` for ordinary functions and objects, if it is known where
    /// to look.
    pub(crate) fn quick_instance_of(&self, v: &Value, f: &Value) -> Option<bool> {
        let Value::Obj(f) = f else { return None };
        if !matches!(self.heap.kind(*f), Kind::Function(_) | Kind::Native(_)) {
            return None;
        }
        // Almost always the built-in one, which does the same as below.
        match self.known_place(*f, k::HAS_INSTANCE)? {
            Some(Value::Obj(o)) if matches!(self.heap.kind(*o), Kind::Native(_)) => {}
            _ => return None,
        }
        let Some(Value::Obj(p)) = self.known_place(*f, k::PROTOTYPE)? else { return None };
        let Value::Obj(o) = v else { return Some(false) };
        let mut at = *o;
        for _ in 0..1000 {
            if matches!(self.heap.kind(at), Kind::Proxy(..)) {
                return None;
            }
            match self.heap.proto(at) {
                Some(x) if x == *p => return Some(true),
                Some(x) => at = x,
                None => return Some(false),
            }
        }
        None
    }

    pub fn instance_of(&mut self, v: &Value, f: &Value) -> Res<bool> {
        let Value::Obj(target) = f else {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        };
        let own = self.get(*target, k::HAS_INSTANCE)?;
        if !own.is_nullish() {
            // Almost always the built-in one, which does the same as below.
            let is_builtin = matches!(&own, Value::Obj(o) if matches!(self.heap.kind(*o), Kind::Native(_)));
            if !is_builtin {
                return Ok(self.call(&own, f.clone(), std::slice::from_ref(v))?.truthy());
            }
        }
        if !self.is_callable(f) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.has_instance(v, *target)
    }

    pub fn has_instance(&mut self, v: &Value, f: Obj) -> Res<bool> {
        if let Kind::Bound(b) = self.heap.kind(f) {
            let target = Value::Obj(b.target);
            return self.instance_of(v, &target);
        }
        let Value::Obj(o) = v else { return Ok(false) };
        let p = self.get(f, k::PROTOTYPE)?;
        let Some(p) = self.object_behind(&p) else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        let mut at = self.get_proto(*o)?;
        let mut steps = 0;
        while let Some(x) = at {
            if x == p {
                return Ok(true);
            }
            steps += 1;
            if steps > 100_000 {
                break;
            }
            at = self.get_proto(x)?;
        }
        Ok(false)
    }
}

impl Default for Vm {
    fn default() -> Vm {
        Vm::new()
    }
}

const TYPES: [&str; 8] = ["undefined", "object", "boolean", "number", "string", "symbol", "bigint", "function"];

fn frame_generator(vm: &Vm) -> bool {
    vm.frames.last().is_some_and(|f| f.generator.is_some())
}

fn compare_big(a: &BigInt, n: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if n.is_nan() {
        return None;
    }
    if n.is_infinite() {
        return Some(if n > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    let whole = BigInt::from_f64(n.floor())?;
    let order = a.cmp(&whole);
    Some(if order == Ordering::Equal && n.fract() != 0.0 { Ordering::Less } else { order })
}

pub fn number_math(op: Op, a: f64, b: f64) -> f64 {
    use crate::convert::to_int32;
    let shift = |b: f64| to_int32(b) as u32 & 31;
    match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Div => a / b,
        Op::Rem => {
            // Whole numbers are the usual case, and much faster this way.
            let (x, y) = (a as u32, b as u32);
            if y != 0 && f64::from(x) == a && f64::from(y) == b && a.is_sign_positive() {
                return f64::from(x % y);
            }
            a % b
        }
        // Unlike in most languages, 1 ** NaN is not a number.
        Op::Exp if b.is_nan() || a.abs() == 1.0 && b.is_infinite() => f64::NAN,
        Op::Exp => a.powf(b),
        Op::BitAnd => f64::from(to_int32(a) & to_int32(b)),
        Op::BitOr => f64::from(to_int32(a) | to_int32(b)),
        Op::BitXor => f64::from(to_int32(a) ^ to_int32(b)),
        Op::Shl => f64::from(to_int32(a) << shift(b)),
        Op::Shr => f64::from(to_int32(a) >> shift(b)),
        _ => f64::from(to_int32(a) as u32 >> shift(b)),
    }
}

/// A shape number no object has, for variables outside of functions.
pub const LEXICAL: u32 = NO_SHAPE - 1;
