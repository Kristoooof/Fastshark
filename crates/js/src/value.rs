//! Values, strings and property keys.

use crate::bigint::BigInt;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// An object: a place in the heap of its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    Accessor(Option<Obj>, Option<Obj>),
    /// Where a variable lives that an inner function uses. Never visible either.
    Cell(CellId),
}

/// A variable shared by several functions.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellId(pub u32);

/// `document.all`: an odd number that says it is `undefined`, but is not the
/// same. Pages only compare with it, to find out about very old browsers.
pub const ALL_BITS: u64 = 0x7FF8_0000_0000_0A11;

impl Value {
    pub fn is_all(&self) -> bool {
        matches!(self, Value::Num(n) if n.to_bits() == ALL_BITS)
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }

    /// `null` or `undefined`
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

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
            (Value::Num(a), Value::Num(b)) => a == b,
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
    Latin(Box<[u8]>),
    Wide(Box<[u16]>),
}

/// Text in UTF-16. Joining two strings only remembers both; they are put
/// together when somebody looks at the characters.
#[derive(Clone, Debug)]
pub struct Str(Rc<StrData>);

#[derive(Debug)]
struct StrData {
    len: usize,
    flat: OnceCell<Flat>,
    halves: RefCell<Option<(Str, Str)>>,
}

thread_local! {
    static LONG_TEXTS: Cell<usize> = const { Cell::new(0) };
}

/// Bytes in long strings of this thread. They live outside of the collector's
/// sight, but must count when a script wants all the memory there is.
pub fn long_texts() -> usize {
    LONG_TEXTS.get()
}

impl Flat {
    fn long_bytes(&self) -> usize {
        let n = match self {
            Flat::Latin(b) => b.len(),
            Flat::Wide(b) => b.len() * 2,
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
        let n = self.flat.get().map_or(0, Flat::long_bytes);
        if n > 0 {
            let _ = LONG_TEXTS.try_with(|t| t.set(t.get().saturating_sub(n)));
        }
        // One after the other: a string built in a loop is a very deep tree.
        let mut rest: Vec<Str> = Vec::new();
        rest.extend(self.halves.get_mut().take().into_iter().flat_map(|(a, b)| [a, b]));
        while let Some(s) = rest.pop() {
            if let Some(mut d) = Rc::into_inner(s.0) {
                rest.extend(d.halves.get_mut().take().into_iter().flat_map(|(a, b)| [a, b]));
            }
        }
    }
}

impl Default for Str {
    fn default() -> Str {
        Str::latin(Box::default())
    }
}

impl Str {
    fn make(len: usize, flat: Flat) -> Str {
        Str(Rc::new(StrData { len, flat: OnceCell::from(flat.counted()), halves: RefCell::new(None) }))
    }

    pub fn latin(b: Box<[u8]>) -> Str {
        Str::make(b.len(), Flat::Latin(b))
    }

    pub fn new(s: &str) -> Str {
        if s.is_ascii() {
            return Str::latin(s.as_bytes().into());
        }
        Str::from_units(&s.encode_utf16().collect::<Vec<u16>>())
    }

    pub fn from_units(u: &[u16]) -> Str {
        if u.iter().all(|c| *c < 256) {
            return Str::latin(u.iter().map(|c| *c as u8).collect());
        }
        Str::make(u.len(), Flat::Wide(u.into()))
    }

    pub fn len(&self) -> usize {
        self.0.len
    }

    pub fn is_empty(&self) -> bool {
        self.0.len == 0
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
            let halves = RefCell::new(Some((self.clone(), o.clone())));
            return Str(Rc::new(StrData { len, flat: OnceCell::new(), halves }));
        }
        match (self.flat(), o.flat()) {
            (Flat::Latin(a), Flat::Latin(b)) => Str::latin([&a[..], &b[..]].concat().into()),
            _ => Str::from_units(&self.units().chain(o.units()).collect::<Vec<u16>>()),
        }
    }

    pub fn flat(&self) -> &Flat {
        self.0.flat.get_or_init(|| {
            let mut parts: Vec<Str> = Vec::new();
            let halves = self.0.halves.take();
            let mut todo: Vec<Str> = halves.into_iter().flat_map(|(a, b)| [b, a]).collect();
            while let Some(s) = todo.pop() {
                if s.0.flat.get().is_none()
                    && let Some((a, b)) = &*s.0.halves.borrow()
                {
                    todo.extend([b.clone(), a.clone()]);
                    continue;
                }
                parts.push(s);
            }
            if parts.iter().all(|p| matches!(p.flat(), Flat::Latin(_))) {
                let mut out = Vec::with_capacity(self.0.len);
                for p in &parts {
                    if let Flat::Latin(b) = p.flat() {
                        out.extend_from_slice(b);
                    }
                }
                return Flat::Latin(out.into()).counted();
            }
            let mut out = Vec::with_capacity(self.0.len);
            parts.iter().for_each(|p| out.extend(p.units()));
            Flat::Wide(out.into()).counted()
        })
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
            Flat::Latin(b) => Str::latin(b[from..to].into()),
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

    pub fn is(&self, s: &str) -> bool {
        match self.flat() {
            Flat::Latin(b) if s.is_ascii() => **b == *s.as_bytes(),
            _ => self.units().eq(s.encode_utf16()),
        }
    }

    pub fn memory(&self) -> usize {
        let flat = match self.0.flat.get() {
            Some(Flat::Latin(b)) => b.len(),
            Some(Flat::Wide(b)) => b.len() * 2,
            None => 0,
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
        match self.flat() {
            Flat::Latin(b) => h.write(b),
            Flat::Wide(b) => b.iter().for_each(|u| h.write_u16(*u)),
        }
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
        let mut a = Atoms { all: Vec::new(), free: Vec::new(), by_text: HashMap::new() };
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
        if let Some(i) = parse_index(s) {
            return Key(i | INDEX);
        }
        if let Some(i) = self.by_text.get(s) {
            return Key(*i);
        }
        s.flat();
        let k = self.add(s.clone(), AtomKind::Text);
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
