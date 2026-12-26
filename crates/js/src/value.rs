//! Values, strings and property keys.

use crate::bigint::BigInt;
use std::cell::{Cell, UnsafeCell};
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;
use std::rc::Rc;

/// A getter or setter. Takes no more room if it is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fun(NonZeroU32);

impl Fun {
    pub fn obj(self) -> Obj {
        Obj(self.0.get() - 1)
    }
}

impl From<Obj> for Fun {
    fn from(o: Obj) -> Fun {
        Fun(NonZeroU32::MIN.saturating_add(o.0))
    }
}

/// An object: a place in the heap of its page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Obj(pub u32);

impl Obj {
    /// First word of a missing object, for machine code.
    pub(crate) fn none_word() -> Option<u64> {
        let pair: (Option<Obj>, Option<Obj>) = (None, None);
        let w = crate::jit::words::<(Option<Obj>, Option<Obj>), 2>(&pair);
        // The number itself may be anything.
        Some((w[0] & 0xFFFF_FFFF) | (w[1] & 0xFFFF_FFFF))
    }
}

/// One word says what it is, and what is small comes right after it.
#[repr(u32)]
#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Str),
    Sym(Key),
    BigInt(Rc<BigInt>),
    Obj(Obj),
    /// A hole in an array, or a variable before its declaration.
    /// Scripts never see it.
    Empty,
    /// What a property with functions holds: getter and setter.
    Accessor(Option<Fun>, Option<Fun>),
    /// Where a variable lives that an inner function uses. Never visible either.
    Cell(CellId),
}

/// The first bytes of a value say what it is, and small contents come right
/// after them. Rust does not promise that, so it is checked while compiling.
mod words {
    use super::{Obj, Value};
    use std::mem::MaybeUninit;

    const fn first(v: &Value) -> u32 {
        // SAFETY: a value is longer than this, and says what it is there.
        unsafe { std::ptr::from_ref(v).cast::<u32>().read() }
    }
    const NUM: u64 = first(&Value::Num(0.0)) as u64;
    const OBJ: u64 = first(&Value::Obj(Obj(0))) as u64;
    const BOOL: u64 = first(&Value::Bool(false)) as u64;
    const UNDEFINED: u64 = first(&Value::Undefined) as u64;
    const NULL: u64 = first(&Value::Null) as u64;
    const _: () = {
        use std::mem::ManuallyDrop;
        assert!(size_of::<Value>() == 16 && align_of::<Value>() == 8);
        assert!(NUM != OBJ && BOOL != NUM && BOOL != OBJ);
        let n = ManuallyDrop::new(Value::Num(1.5));
        let o = ManuallyDrop::new(Value::Obj(Obj(0x1234_5678)));
        let b = ManuallyDrop::new(Value::Bool(true));
        // SAFETY: inside of the values; if there was nothing, this would not
        // compile.
        unsafe {
            assert!((&raw const n).cast::<f64>().add(1).read() == 1.5);
            assert!((&raw const o).cast::<u32>().add(1).read() == 0x1234_5678);
            assert!((&raw const b).cast::<u8>().add(4).read() == 1);
        }
    };

    impl Value {
        /// Whether dropping it means anything, or copying it more than its
        /// bytes.
        #[inline(always)]
        pub(crate) fn owns(&self) -> bool {
            matches!(self, Value::Str(_) | Value::BigInt(_))
        }

        /// Puts a copy of `from` where nothing is.
        ///
        /// It is copied in two halves, one after the other, and written like
        /// that everywhere where it matters: reading at once what was just
        /// written in parts makes the processor wait, for longer than most
        /// instructions take.
        ///
        /// # Safety
        /// A value, and a place for one.
        #[inline(always)]
        pub(crate) unsafe fn copy_to(from: *const Value, to: *mut Value) {
            // SAFETY: the caller's promise. What counts the owners is told
            // that there is one more.
            unsafe {
                if (*from).owns() {
                    to.write((*from).clone());
                    return;
                }
                Value::move_to(from, to);
            }
        }

        /// The same without a copy: `from` is no value any more.
        ///
        /// # Safety
        /// As for `copy_to`.
        #[inline(always)]
        pub(crate) unsafe fn move_to(from: *const Value, to: *mut Value) {
            let (from, to) = (from.cast::<MaybeUninit<u64>>(), to.cast::<MaybeUninit<u64>>());
            // SAFETY: the caller's promise. Volatile only keeps the compiler
            // from making one instruction of both halves.
            unsafe {
                let (a, b) = (from.read_volatile(), from.add(1).read_volatile());
                to.write_volatile(a);
                to.add(1).write_volatile(b);
            }
        }

        /// Writes a value whose kind is known where this is used.
        ///
        /// # Safety
        /// A place for a value. If there is one, it is forgotten.
        #[inline(always)]
        pub(crate) unsafe fn put(self, to: *mut Value) {
            let word = match &self {
                Value::Num(_) => NUM,
                Value::Obj(o) => OBJ | u64::from(o.0) << 32,
                Value::Bool(b) => BOOL | u64::from(*b) << 32,
                Value::Undefined => UNDEFINED,
                Value::Null => NULL,
                // SAFETY: the caller's promise.
                _ => return unsafe { to.write(self) },
            };
            // SAFETY: the same, and the layout is checked above.
            unsafe {
                to.cast::<u64>().write(word);
                if let Value::Num(n) = self {
                    to.cast::<f64>().add(1).write(n);
                }
            }
        }
    }
}

/// A variable shared by several functions.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellId(pub u32);

const FIRST_HALF: u32 = 0x10_F800;

fn half(unit: u16) -> char {
    char::from_u32(FIRST_HALF + u32::from(unit) - 0xD800).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// The half of a character that `c` stands for in a source text.
pub fn half_of(c: char) -> Option<u16> {
    (c as u32).checked_sub(FIRST_HALF).map(|n| 0xD800 + n as u16)
}

/// `document.all`: an odd number that says it is `undefined`, but is not the
/// same. Pages only compare with it, to find out about very old browsers.
pub const ALL_BITS: u64 = 0x7FF8_0000_0000_0A11;

impl Value {
    /// What a property with these functions holds.
    pub fn accessor(get: Option<Obj>, set: Option<Obj>) -> Value {
        Value::Accessor(get.map(Fun::from), set.map(Fun::from))
    }

    #[inline]
    pub fn is_all(&self) -> bool {
        matches!(self, Value::Num(n) if n.to_bits() == ALL_BITS)
    }

    #[inline]
    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }

    /// `null` or `undefined`
    #[inline]
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

    #[inline]
    pub fn as_obj(&self) -> Option<Obj> {
        if let Value::Obj(o) = self { Some(*o) } else { None }
    }

    pub fn str(s: &str) -> Value {
        Value::Str(Str::new(s))
    }

    /// Holes read as `undefined`.
    pub fn or_undefined(self) -> Value {
        if self.is_empty() { Value::Undefined } else { self }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null | Value::Empty => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::BigInt(b) => !b.is_zero(),
            Value::Sym(_) | Value::Obj(_) | Value::Accessor(..) | Value::Cell(_) => true,
        }
    }

    /// `===`
    pub fn strict_eq(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Num(a), Value::Num(b)) => a == b || self.is_all() && o.is_all(),
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Obj(a), Value::Obj(b)) => a == b,
            (Value::Sym(a), Value::Sym(b)) => a == b,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            _ => false,
        }
    }

    /// Like `===`, but `NaN` equals itself (`Map`, `includes`).
    pub fn same_value_zero(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Num(a), Value::Num(b)) => a == b || a.is_nan() && b.is_nan(),
            _ => self.strict_eq(o),
        }
    }

    /// `Object.is`: also tells `0` from `-0`.
    pub fn same_value(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Num(a), Value::Num(b)) => a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan(),
            _ => self.strict_eq(o),
        }
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Bool(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Value {
        Value::Num(v)
    }
}
impl From<usize> for Value {
    fn from(v: usize) -> Value {
        Value::Num(v as f64)
    }
}
impl From<Obj> for Value {
    fn from(v: Obj) -> Value {
        Value::Obj(v)
    }
}
impl From<Str> for Value {
    fn from(v: Str) -> Value {
        Value::Str(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::str(v)
    }
}
impl From<String> for Value {
    fn from(v: String) -> Value {
        Value::str(&v)
    }
}

// ---- Strings ----

/// The longest string; the same limit as in Chromium.
pub const MAX_STRING: usize = (1 << 29) - 24;

#[derive(Debug, PartialEq, Eq)]
pub enum Flat {
    /// All characters fit into a byte. Always used when possible, so equal
    /// strings have equal representations.
    Latin(Vec<u8>),
    Wide(Vec<u16>),
}

/// Text in UTF-16. Joining two strings only remembers both; they are put
/// together when somebody looks at the characters.
#[derive(Clone, Debug)]
pub struct Str(Rc<StrData>);

#[derive(Debug)]
struct StrData {
    /// Changes once from halves to characters. After that only `append`
    /// changes it, when there is no other reference.
    text: UnsafeCell<Text>,
    /// 0 if nobody has asked yet.
    hash: Cell<u32>,
    /// Where it may be among the names, plus one.
    name: Cell<u32>,
}

#[derive(Debug)]
enum Text {
    Flat(Flat),
    Halves(u32, Str, Str),
}

thread_local! {
    /// All texts with one character of one byte, as soon as they are needed.
    static SINGLES: UnsafeCell<[Option<Str>; 256]> = const { UnsafeCell::new([const { None }; 256]) };
    static LONG_TEXTS: Cell<usize> = const { Cell::new(0) };
}

/// Bytes in long strings of this thread. They live outside of the collector's
/// sight, but must count when a script wants all the memory there is.
pub fn long_texts() -> usize {
    LONG_TEXTS.get()
}

impl Flat {
    fn len(&self) -> usize {
        match self {
            Flat::Latin(b) => b.len(),
            Flat::Wide(b) => b.len(),
        }
    }

    fn long_bytes(&self) -> usize {
        let n = match self {
            Flat::Latin(b) => b.capacity(),
            Flat::Wide(b) => b.capacity() * 2,
        };
        if n < 4096 { 0 } else { n }
    }

    fn counted(self) -> Flat {
        let n = self.long_bytes();
        if n > 0 {
            let _ = LONG_TEXTS.try_with(|t| t.set(t.get() + n));
        }
        self
    }
}

impl Drop for StrData {
    fn drop(&mut self) {
        let halves = match self.text.get_mut() {
            Text::Flat(f) => {
                let n = f.long_bytes();
                if n > 0 {
                    let _ = LONG_TEXTS.try_with(|t| t.set(t.get().saturating_sub(n)));
                }
                return;
            }
            t => std::mem::replace(t, Text::Flat(Flat::Latin(Vec::new()))),
        };
        // One after the other: a string built in a loop is a very deep tree.
        let Text::Halves(_, a, b) = halves else { return };
        let mut rest = vec![a, b];
        while let Some(s) = rest.pop() {
            if let Some(mut d) = Rc::into_inner(s.0)
                && let t @ Text::Halves(..) = d.text.get_mut()
                && let Text::Halves(_, a, b) = std::mem::replace(t, Text::Flat(Flat::Latin(Vec::new())))
            {
                rest.extend([a, b]);
            }
        }
    }
}

/// Where a text with one byte for each character has what, counted from what
/// `Value` points to: for machine code.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextLayout {
    /// This word is `mark` for such texts and for no others.
    pub kind: i32,
    pub mark: u64,
    pub ptr: i32,
    pub len: i32,
}

impl Str {
    pub(crate) fn layout() -> Option<TextLayout> {
        const WORDS: usize = (size_of::<StrData>() + 16) / 8;
        let look = |s: &Str| {
            let start = crate::jit::words::<Str, 1>(s)[0] as *const [u64; WORDS];
            // SAFETY: the counters and the text, which `s` keeps.
            unsafe { crate::jit::words::<[u64; WORDS], WORDS>(&*start) }
        };
        let (a, b) = (Str::latin([65; 777]), Str::latin([66; 1555]));
        let wide = Str::from_units(&[0x3041; 777]);
        let halves = Str::make(Text::Halves(777, a.clone(), b.clone()));
        let kept = a.clone();
        let (wa, wb, ww, wh) = (look(&a), look(&b), look(&wide), look(&halves));
        // Both kinds of `Rc` count at the beginning.
        if wa[0] != 3 || wb[0] != 2 || ww[0] != 1 {
            return None;
        }
        drop(kept);
        let Flat::Latin(text) = a.flat() else { return None };
        let find = |v: u64, w: &[u64]| w.iter().position(|x| *x == v);
        let ptr = find(text.as_ptr() as u64, &wa)?;
        // The capacity may be the same as the length.
        let len = (2..WORDS).rev().find(|i| wa[*i] == 777 && wb[*i] == 1555 && ww[*i] == 777)?;
        let kind = (2..WORDS).find(|i| {
            let i = *i;
            // The upper half may be anything, if the mark is a short one.
            wa[i] as u32 == wb[i] as u32 && wa[i] as u32 != ww[i] as u32 && wa[i] as u32 != wh[i] as u32
        })?;
        Some(TextLayout {
            kind: kind as i32 * 8,
            mark: wa[kind] & 0xFFFF_FFFF,
            ptr: ptr as i32 * 8,
            len: len as i32 * 8,
        })
    }
}

impl Default for Str {
    fn default() -> Str {
        Str::latin(Vec::new())
    }
}

impl Str {
    fn make(text: Text) -> Str {
        Str(Rc::new(StrData { text: UnsafeCell::new(text), hash: Cell::new(0), name: Cell::new(0) }))
    }

    fn text(&self) -> &Text {
        // SAFETY: it is only changed by `flat`, which keeps the halves no one
        // refers to, and by `append`, where nobody else has the string.
        unsafe { &*self.0.text.get() }
    }

    /// A text with one character. There is only one of each.
    pub fn single(c: u8) -> Str {
        let make = || Str::make(Text::Flat(Flat::Latin(vec![c])));
        // SAFETY: only this thread has it, and only here, where nothing else
        // happens before the reference is gone.
        SINGLES
            .try_with(|all| unsafe { (*all.get())[c as usize].get_or_insert_with(make).clone() })
            .unwrap_or_else(|_| make())
    }

    pub fn latin(b: impl Into<Vec<u8>>) -> Str {
        Str::make(Text::Flat(Flat::Latin(b.into()).counted()))
    }

    pub fn new(s: &str) -> Str {
        if s.is_ascii() {
            return Str::latin(s.as_bytes());
        }
        Str::from_units(&s.encode_utf16().collect::<Vec<u16>>())
    }

    pub fn from_units(u: &[u16]) -> Str {
        if let [c @ 0..256] = u {
            return Str::single(*c as u8);
        }
        if u.iter().all(|c| *c < 256) {
            return Str::latin(u.iter().map(|c| *c as u8).collect::<Vec<u8>>());
        }
        Str::make(Text::Flat(Flat::Wide(u.into()).counted()))
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self.text() {
            Text::Flat(f) => f.len(),
            Text::Halves(n, ..) => *n as usize,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn ptr_eq(&self, o: &Str) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }

    /// Nobody but the caller refers to this string.
    pub fn is_unique(&self) -> bool {
        Rc::strong_count(&self.0) == 1
    }

    /// The caller has checked the length against `MAX_STRING`.
    pub fn concat(&self, o: &Str) -> Str {
        if self.is_empty() {
            return o.clone();
        }
        if o.is_empty() {
            return self.clone();
        }
        let len = self.len() + o.len();
        if len > 24 {
            return Str::make(Text::Halves(len as u32, self.clone(), o.clone()));
        }
        match (self.flat(), o.flat()) {
            (Flat::Latin(a), Flat::Latin(b)) => Str::latin([&a[..], &b[..]].concat()),
            _ => Str::from_units(&self.units().chain(o.units()).collect::<Vec<u16>>()),
        }
    }

    /// All of them as one short text. Only if nobody has to be asked how they
    /// look, and there is no longer one that is better left in parts.
    pub fn join(parts: &[Value]) -> Option<Str> {
        const LONG: usize = 256;
        let mut out = Vec::with_capacity(LONG);
        for v in parts {
            match v {
                Value::Str(s) if s.len() + out.len() <= LONG => match s.flat() {
                    Flat::Latin(b) => out.extend_from_slice(b),
                    Flat::Wide(_) => return None,
                },
                Value::Num(n) => out.extend_from_slice(crate::convert::number_to_string(*n).as_bytes()),
                Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
                _ => return None,
            }
        }
        Some(Str::latin(out.as_slice()))
    }

    /// Adds to a string that nobody else refers to. False if others do; the
    /// caller has checked the length.
    pub fn append(&mut self, o: &Str) -> bool {
        match o.flat() {
            Flat::Latin(b) => self.append_latin(b),
            Flat::Wide(b) => self.change(|f| match f {
                Flat::Wide(a) => {
                    a.extend_from_slice(b);
                    true
                }
                Flat::Latin(_) => false,
            }),
        }
    }

    pub fn append_latin(&mut self, b: &[u8]) -> bool {
        self.change(|f| {
            match f {
                Flat::Latin(a) => a.extend_from_slice(b),
                Flat::Wide(a) => a.extend(b.iter().map(|c| u16::from(*c))),
            }
            true
        })
    }

    fn change(&mut self, f: impl FnOnce(&mut Flat) -> bool) -> bool {
        self.flat();
        let Some(d) = Rc::get_mut(&mut self.0) else { return false };
        let Text::Flat(flat) = d.text.get_mut() else { return false };
        let before = flat.long_bytes();
        let done = f(flat);
        d.hash.set(0);
        let after = flat.long_bytes();
        if after != before {
            let _ = LONG_TEXTS.try_with(|t| t.set((t.get() + after).saturating_sub(before)));
        }
        done
    }

    #[inline]
    pub fn flat(&self) -> &Flat {
        match self.text() {
            Text::Flat(f) => f,
            Text::Halves(..) => self.put_together(),
        }
    }

    #[cold]
    fn put_together(&self) -> &Flat {
        /// Hands on the flat texts from left to right.
        fn each<'a>(top: &'a Str, mut f: impl FnMut(&'a Flat)) {
            let mut todo = vec![top];
            while let Some(s) = todo.pop() {
                match s.text() {
                    Text::Halves(_, a, b) => todo.extend([b, a]),
                    Text::Flat(t) => f(t),
                }
            }
        }
        let mut is_latin = true;
        each(self, |t| is_latin &= matches!(t, Flat::Latin(_)));
        let len = self.len();
        let flat = if is_latin {
            let mut out = Vec::with_capacity(len);
            each(self, |t| {
                if let Flat::Latin(b) = t {
                    out.extend_from_slice(b);
                }
            });
            Flat::Latin(out)
        } else {
            let mut out: Vec<u16> = Vec::with_capacity(len);
            each(self, |t| match t {
                Flat::Latin(b) => out.extend(b.iter().map(|c| u16::from(*c))),
                Flat::Wide(b) => out.extend_from_slice(b),
            });
            Flat::Wide(out)
        };
        // SAFETY: references to the halves do not leave this module, and none
        // is alive here. Characters are never replaced by this.
        let old = unsafe { std::mem::replace(&mut *self.0.text.get(), Text::Flat(flat.counted())) };
        // Drops the halves, which may be a deep tree, like any other string.
        drop(StrData { text: UnsafeCell::new(old), hash: Cell::new(0), name: Cell::new(0) });
        self.flat()
    }

    pub fn is_latin(&self) -> bool {
        matches!(self.flat(), Flat::Latin(_))
    }

    /// The same for equal strings, and remembered.
    pub fn quick_hash(&self) -> u32 {
        let known = self.0.hash.get();
        if known != 0 {
            return known;
        }
        let mut h = QuickHasher::default();
        match self.flat() {
            Flat::Latin(b) => h.write(b),
            Flat::Wide(b) => b.iter().for_each(|u| h.write_u16(*u)),
        }
        let n = h.finish();
        let n = ((n >> 32) as u32 ^ n as u32).max(1);
        self.0.hash.set(n);
        n
    }

    /// The caller has checked `i < len`; anything else gives 0.
    pub fn unit(&self, i: usize) -> u16 {
        match self.flat() {
            Flat::Latin(b) => b.get(i).copied().map_or(0, u16::from),
            Flat::Wide(b) => b.get(i).copied().unwrap_or(0),
        }
    }

    pub fn units(&self) -> Units<'_> {
        Units { flat: self.flat(), from: 0, to: self.len() }
    }

    pub fn to_units(&self) -> Vec<u16> {
        self.units().collect()
    }

    pub fn slice(&self, from: usize, to: usize) -> Str {
        let to = to.min(self.len());
        if from == 0 && to == self.len() {
            return self.clone();
        }
        if from >= to {
            return Str::default();
        }
        match self.flat() {
            Flat::Latin(b) if to - from == 1 => Str::single(b[from]),
            Flat::Latin(b) => Str::latin(&b[from..to]),
            Flat::Wide(b) => Str::from_units(&b[from..to]),
        }
    }

    /// First occurrence of `what` at or after `from`.
    pub fn find(&self, what: &Str, from: usize) -> Option<usize> {
        fn search<A: Copy, B: Copy>(all: &[A], what: &[B], from: usize, eq: impl Fn(A, B) -> bool) -> Option<usize> {
            let last = all.len().checked_sub(what.len())?;
            let Some(first) = what.first() else { return (from <= last).then_some(from) };
            (from..=last).find(|i| eq(all[*i], *first) && all[*i..].iter().zip(what).all(|(a, b)| eq(*a, *b)))
        }
        match (self.flat(), what.flat()) {
            (Flat::Latin(a), Flat::Latin(b)) => search(a, b, from, |a, b| a == b),
            (Flat::Wide(a), Flat::Latin(b)) => search(a, b, from, |a, b| a == u16::from(b)),
            (Flat::Wide(a), Flat::Wide(b)) => search(a, b, from, |a, b| a == b),
            (Flat::Latin(_), Flat::Wide(_)) => None,
        }
    }

    /// Last occurrence of `what` at or before `from`.
    pub fn rfind(&self, what: &Str, from: usize) -> Option<usize> {
        let last = self.len().checked_sub(what.len())?.min(from);
        (0..=last).rev().find(|i| (0..what.len()).all(|k| self.unit(i + k) == what.unit(k)))
    }

    /// The code point at `i` and how many units it takes.
    pub fn code_point(&self, i: usize) -> (u32, usize) {
        let a = self.unit(i);
        if (0xD800..0xDC00).contains(&a) && i + 1 < self.len() {
            let b = self.unit(i + 1);
            if (0xDC00..0xE000).contains(&b) {
                return (0x10000 + ((u32::from(a) - 0xD800) << 10) + u32::from(b) - 0xDC00, 2);
            }
        }
        (u32::from(a), 1)
    }

    /// Unpaired halves become replacement characters.
    pub fn to_text(&self) -> String {
        match self.flat() {
            Flat::Latin(b) if b.is_ascii() => String::from_utf8_lossy(b).into_owned(),
            Flat::Latin(b) => b.iter().map(|c| *c as char).collect(),
            Flat::Wide(b) => String::from_utf16_lossy(b),
        }
    }

    /// Text for the parser. Halves of characters, which such text cannot have,
    /// become characters that nobody uses.
    pub fn to_source(&self) -> String {
        match self.flat() {
            Flat::Latin(_) => self.to_text(),
            Flat::Wide(b) => char::decode_utf16(b.iter().copied())
                .map(|c| c.unwrap_or_else(|e| half(e.unpaired_surrogate())))
                .collect(),
        }
    }

    /// The way back.
    pub fn from_source(s: &str) -> Str {
        if s.is_ascii() || !s.chars().any(|c| half_of(c).is_some()) {
            return Str::new(s);
        }
        let mut out = Vec::new();
        for c in s.chars() {
            match half_of(c) {
                Some(u) => out.push(u),
                None => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        Str::from_units(&out)
    }

    pub fn is(&self, s: &str) -> bool {
        match self.flat() {
            Flat::Latin(b) if s.is_ascii() => **b == *s.as_bytes(),
            _ => self.units().eq(s.encode_utf16()),
        }
    }

    pub fn memory(&self) -> usize {
        let flat = match self.text() {
            Text::Flat(Flat::Latin(b)) => b.capacity(),
            Text::Flat(Flat::Wide(b)) => b.capacity() * 2,
            Text::Halves(..) => 0,
        };
        size_of::<StrData>() + 16 + flat
    }
}

/// The UTF-16 units of a string.
#[derive(Clone)]
pub struct Units<'a> {
    flat: &'a Flat,
    from: usize,
    to: usize,
}

impl Iterator for Units<'_> {
    type Item = u16;
    fn next(&mut self) -> Option<u16> {
        if self.from >= self.to {
            return None;
        }
        self.from += 1;
        match self.flat {
            Flat::Latin(b) => Some(u16::from(b[self.from - 1])),
            Flat::Wide(b) => Some(b[self.from - 1]),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.to - self.from, Some(self.to - self.from))
    }
}

impl PartialEq for Str {
    fn eq(&self, o: &Str) -> bool {
        self.ptr_eq(o) || self.len() == o.len() && self.flat() == o.flat()
    }
}
impl Eq for Str {}

impl Hash for Str {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u32(self.quick_hash());
    }
}

/// Fast rather than safe against made-up keys: a page can only slow down
/// itself with those.
#[derive(Clone, Copy, Default)]
pub struct QuickHasher(u64);

pub type QuickHash = std::hash::BuildHasherDefault<QuickHasher>;
pub type HashMap<K, V> = std::collections::HashMap<K, V, QuickHash>;
pub type HashSet<K> = std::collections::HashSet<K, QuickHash>;

impl Hasher for QuickHasher {
    #[inline]
    fn write(&mut self, b: &[u8]) {
        let (words, rest) = b.as_chunks::<8>();
        words.iter().for_each(|w| self.write_u64(u64::from_le_bytes(*w)));
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.write_u64(u64::from_le_bytes(last) ^ (b.len() as u64) << 56);
    }
    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.write_u64(n.into());
    }
    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.write_u64(n.into());
    }
    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n.into());
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        let m = u128::from(self.0.rotate_left(23) ^ n ^ 0x9E37_79B9_7F4A_7C15) * 0xD6E8_FEB8_6659_FD93_u128;
        self.0 = (m >> 64) as u64 ^ m as u64;
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

impl PartialOrd for Str {
    fn partial_cmp(&self, o: &Str) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Str {
    fn cmp(&self, o: &Str) -> std::cmp::Ordering {
        match (self.flat(), o.flat()) {
            (Flat::Latin(a), Flat::Latin(b)) => a.cmp(b),
            _ => self.units().cmp(o.units()),
        }
    }
}

// ---- Keys ----

/// The name of a property: a small number, an interned string or a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(u32);

const INDEX: u32 = 1 << 31;

impl Key {
    pub fn number(self) -> u32 {
        self.0
    }

    pub(crate) fn from_number(n: u32) -> Key {
        Key(n)
    }

    pub fn index(i: u32) -> Option<Key> {
        (i < INDEX).then_some(Key(i | INDEX))
    }

    pub fn as_index(self) -> Option<u32> {
        (self.0 & INDEX != 0).then_some(self.0 & !INDEX)
    }

    pub const fn atom(id: u32) -> Key {
        Key(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomKind {
    Text,
    Symbol,
    /// `#name` of one class. Never listed.
    Private,
}

struct Atom {
    text: Str,
    kind: AtomKind,
    /// Used by code or by the engine itself.
    pinned: bool,
    marked: bool,
}

/// All names a page uses. Equal names have equal keys.
pub struct Atoms {
    all: Vec<Option<Atom>>,
    free: Vec<u32>,
    by_text: HashMap<Str, u32>,
}

/// A number below 2³¹ in its usual form.
fn parse_index(s: &Str) -> Option<u32> {
    if !(1..=10).contains(&s.len()) || s.len() > 1 && s.unit(0) == 48 {
        return None;
    }
    let mut n = 0u64;
    for u in s.units() {
        n = n * 10 + u64::from(u.checked_sub(48).filter(|d| *d < 10)?);
    }
    u32::try_from(n).ok().filter(|n| *n < INDEX)
}

impl Atoms {
    pub fn new(names: &[&str], symbols: &[&str]) -> Atoms {
        let mut a = Atoms { all: Vec::new(), free: Vec::new(), by_text: HashMap::default() };
        for n in names {
            let k = a.key(&Str::new(n));
            a.pin(k);
        }
        for n in symbols {
            let k = a.add(Str::new(n), AtomKind::Symbol);
            a.pin(k);
        }
        a
    }

    fn add(&mut self, text: Str, kind: AtomKind) -> Key {
        let atom = Some(Atom { text, kind, pinned: false, marked: true });
        match self.free.pop() {
            Some(i) => {
                self.all[i as usize] = atom;
                Key(i)
            }
            None => {
                self.all.push(atom);
                Key(self.all.len() as u32 - 1)
            }
        }
    }

    pub fn key(&mut self, s: &Str) -> Key {
        let place = s.0.name.get().wrapping_sub(1);
        if let Some(Some(a)) = self.all.get(place as usize)
            && a.text.ptr_eq(s)
            && a.kind == AtomKind::Text
        {
            return Key(place);
        }
        if let Some(i) = parse_index(s) {
            return Key(i | INDEX);
        }
        if let Some(i) = self.by_text.get(s) {
            return Key(*i);
        }
        s.flat();
        let k = self.add(s.clone(), AtomKind::Text);
        s.0.name.set(k.0 + 1);
        self.by_text.insert(s.clone(), k.0);
        k
    }

    pub fn symbol(&mut self, description: Str) -> Key {
        self.add(description, AtomKind::Symbol)
    }

    pub fn private(&mut self, name: Str) -> Key {
        self.add(name, AtomKind::Private)
    }

    pub fn pin(&mut self, k: Key) {
        if k.as_index().is_none()
            && let Some(Some(a)) = self.all.get_mut(k.0 as usize)
        {
            a.pinned = true;
        }
    }

    pub fn kind(&self, k: Key) -> AtomKind {
        if k.as_index().is_some() {
            return AtomKind::Text;
        }
        self.all.get(k.0 as usize).and_then(Option::as_ref).map_or(AtomKind::Text, |a| a.kind)
    }

    /// The number, if this is the text of one that arrays can have, but that
    /// is no `Key::as_index`.
    pub fn large_index(&self, k: Key) -> Option<u32> {
        let text = &self.all.get(k.0 as usize)?.as_ref()?.text;
        if text.len() != 10 {
            return None;
        }
        let text = text.to_text();
        text.parse().ok().filter(|i: &u32| *i != u32::MAX && !text.starts_with(['0', '+']))
    }

    /// The name, or the description of a symbol.
    pub fn text(&self, k: Key) -> Str {
        match k.as_index() {
            Some(i) => Str::new(&i.to_string()),
            None => self.all.get(k.0 as usize).and_then(Option::as_ref).map_or_else(Str::default, |a| a.text.clone()),
        }
    }

    pub fn mark(&mut self, k: Key) {
        if k.as_index().is_none()
            && let Some(Some(a)) = self.all.get_mut(k.0 as usize)
        {
            a.marked = true;
        }
    }

    /// Forgets names nobody uses any more.
    pub fn sweep(&mut self) {
        for (i, slot) in self.all.iter_mut().enumerate() {
            let Some(a) = slot else { continue };
            if a.marked || a.pinned {
                a.marked = false;
                continue;
            }
            if a.kind == AtomKind::Text {
                self.by_text.remove(&a.text);
            }
            *slot = None;
            self.free.push(i as u32);
        }
    }

    pub fn len(&self) -> usize {
        self.all.len() - self.free.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings() {
        let a = Str::new("árvíztűrő");
        assert_eq!((a.len(), a.to_text().as_str(), a.unit(0)), (9, "árvíztűrő", 0xE1));
        assert_eq!(a.slice(0, 4), Str::new("árví"));
        assert!(matches!(a.slice(0, 4).flat(), Flat::Latin(_)));
        let long = (0..1000).fold(Str::default(), |s, i| s.concat(&Str::new(&i.to_string())));
        assert_eq!(long.to_text(), (0..1000).map(|i| i.to_string()).collect::<String>());
        assert_eq!(a.find(&Str::new("z"), 0), Some(4));
        assert_eq!((a.find(&Str::new(""), 9), a.find(&Str::new(""), 10)), (Some(9), None));
        assert_eq!(Str::new("abcabc").rfind(&Str::new("bc"), 9), Some(4));
        assert_eq!(Str::new("a😀").code_point(1), (0x1F600, 2));
        assert!(Str::new("a") < Str::new("b") && Str::new("a") < Str::new("ű") && Str::new("ab").is("ab"));
        // Neither putting together nor dropping a deep tree may use up the stack.
        let x = Str::new("0123456789");
        let deep = (0..300_000).fold(Str::default(), |s, _| s.concat(&x));
        drop(deep.clone());
        assert_eq!(deep.unit(2_999_999), 57);
        drop((0..300_000).fold(Str::default(), |s, _| x.concat(&s)));
    }

    #[test]
    fn keys() {
        let mut a = Atoms::new(&["length"], &["iterator"]);
        let (x, s) = (a.key(&Str::new("x")), a.symbol(Str::new("x")));
        assert!(x != s && x == a.key(&Str::new("x")) && a.kind(s) == AtomKind::Symbol);
        assert_eq!(a.key(&Str::new("42")).as_index(), Some(42));
        for not in ["042", "-1", "4294967296", "1.5", "", "2147483648"] {
            assert_eq!(a.key(&Str::new(not)).as_index(), None, "{not}");
        }
        a.sweep(); // new names survive once
        a.mark(x);
        a.sweep();
        assert!(a.text(x).is("x") && a.text(s).is_empty() && a.key(&Str::new("length")) == Key::atom(0));
    }
}
