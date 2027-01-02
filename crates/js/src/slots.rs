//! The properties of an object: a list whose first few values are right
//! behind the object, if it has room there, see `objects`. Most of those with
//! properties have no more than that. So they are made and freed without
//! asking for memory, and reading a property does not have to wait for another
//! part of it.

use crate::heap::Object;
use crate::value::Value;
use std::mem::{ManuallyDrop, MaybeUninit, offset_of};
use std::ops::{Deref, DerefMut};

/// How many are right behind the object.
pub const NEAR: usize = 4;
/// More than that only fits into a dictionary.
pub const MOST: usize = 60_000;

/// The room for them.
#[repr(C, align(64))]
pub struct Near([MaybeUninit<Value>; NEAR]);

impl Default for Near {
    fn default() -> Near {
        Near([const { MaybeUninit::uninit() }; NEAR])
    }
}

/// A list with `far` null is only good where it is, in front of its `Near`.
/// Nobody outside of this file gets such a one in his hands: `begin` makes them.
#[repr(C, packed(4))]
pub struct Slots {
    len: u16,
    /// For how many there is memory.
    room: u16,
    /// Where they are, or null if they are near.
    far: *mut Value,
}

/// From the list to the values behind the object.
const DISTANCE: usize = size_of::<Object>() - offset_of!(Object, slots);

impl Slots {
    pub(crate) const LEN: usize = offset_of!(Slots, len);
    pub(crate) const ROOM: usize = offset_of!(Slots, room);
    /// Where the address of the values is, or null.
    pub(crate) const FAR: usize = offset_of!(Slots, far);

    #[inline(always)]
    pub(crate) fn new() -> Slots {
        Slots { len: 0, room: 0, far: std::ptr::dangling_mut() }
    }

    /// Makes an empty one at a place where nothing was.
    ///
    /// # Safety
    /// A place for one, in an object that has a `Near` behind it if `is_near`.
    #[inline(always)]
    pub(crate) unsafe fn begin(to: *mut Slots, is_near: bool, room: usize) {
        // SAFETY: the caller's promise. The values need no beginning.
        unsafe {
            if is_near {
                to.write(Slots { len: 0, room: NEAR as u16, far: std::ptr::null_mut() });
            } else {
                to.write(Slots::new());
                if room > 0 {
                    (*to).grow(room);
                }
            }
        }
    }

    /// Moves the last `n` values of a list to where there is nothing yet.
    #[inline(always)]
    pub(crate) fn fill(&mut self, all: &mut Vec<Value>, n: usize) {
        assert!(self.len == 0 && all.len() >= n);
        if usize::from(self.room) < n {
            self.grow(n);
        }
        let at = all.len() - n;
        // SAFETY: there are that many, and there is room for them. One by
        // one, see `Value::copy_to`.
        unsafe {
            all.set_len(at);
            let to = self.start_mut();
            for i in 0..n {
                Value::move_to(all.as_ptr().add(at + i), to.add(i));
            }
        }
        self.len = n as u16;
    }

    #[inline(always)]
    fn is_near(&self) -> bool {
        self.far.is_null()
    }

    #[inline(always)]
    fn start(&self) -> *const Value {
        // The object never moves without its room.
        if self.is_near() { std::ptr::from_ref(self).wrapping_byte_add(DISTANCE).cast() } else { self.far }
    }

    #[inline(always)]
    fn start_mut(&mut self) -> *mut Value {
        if self.is_near() { std::ptr::from_mut(self).wrapping_byte_add(DISTANCE).cast() } else { self.far }
    }

    /// Bytes outside of the object.
    pub fn far(&self) -> usize {
        if self.is_near() { 0 } else { self.room as usize * size_of::<Value>() }
    }

    /// Takes everything out. The room that is near stays.
    pub fn take(&mut self) -> Vec<Value> {
        let (n, from) = (usize::from(std::mem::take(&mut self.len)), self.start_mut());
        if !self.is_near() {
            let room = usize::from(std::mem::take(&mut self.room));
            self.far = std::ptr::dangling_mut();
            // SAFETY: that is where it came from, see `keep`.
            return unsafe { Vec::from_raw_parts(from, n, room) };
        }
        // SAFETY: there are that many, and nobody else has them any more.
        (0..n).map(|i| unsafe { from.add(i).read() }).collect()
    }

    /// Makes room for `n` in all.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, n: usize) {
        assert!(n <= usize::from(u16::MAX), "too many properties");
        let mut all = Vec::with_capacity(n);
        all.append(&mut self.take());
        *self = all.into();
    }

    /// More room, as there is none left.
    #[cold]
    #[inline(never)]
    fn grow_more(&mut self) {
        self.grow((usize::from(self.room) * 2).clamp(NEAR, usize::from(u16::MAX)).max(usize::from(self.room) + 1));
    }

    /// Nothing is near after that, so it can be moved.
    pub(crate) fn leave(&mut self) {
        if self.is_near() {
            let all = self.take();
            *self = all.into();
        }
    }

    /// Uses the room behind the object again, if there is nothing yet.
    ///
    /// # Safety
    /// The object has such room.
    pub(crate) unsafe fn come_near(&mut self) {
        if self.room == 0 {
            (self.room, self.far) = (NEAR as u16, std::ptr::null_mut());
        }
    }

    /// Copies a value to the end, or takes it from where it is.
    ///
    /// # Safety
    /// `from` is a value outside of this list.
    #[inline(always)]
    pub(crate) unsafe fn push_from(&mut self, from: *const Value, takes: bool) {
        if self.len == self.room {
            self.grow_more();
        }
        // SAFETY: there is room for one more, and the caller's promise.
        unsafe {
            let to = self.start_mut().add(self.len as usize);
            if takes { Value::move_to(from, to) } else { Value::copy_to(from, to) }
        }
        self.len += 1;
    }

    #[inline(always)]
    pub fn push(&mut self, v: Value) {
        if self.len == self.room {
            self.grow_more();
        }
        // SAFETY: there is room for one more.
        unsafe { self.start_mut().add(self.len as usize).write(v) };
        self.len += 1;
    }

    pub fn reserve_exact(&mut self, more: usize) {
        let n = self.len as usize + more;
        if n > self.room as usize {
            self.grow(n);
        }
    }

    /// Appends copies of all of these.
    pub(crate) fn copy_all(&mut self, from: &[Value]) {
        self.reserve_exact(from.len());
        for v in from {
            // SAFETY: a value that is not in here.
            unsafe { self.push_from(v, false) };
        }
    }

    pub fn shrink_to_fit(&mut self) {
        if !self.is_near() && self.len < self.room {
            let mut all = self.take();
            all.shrink_to_fit();
            *self = all.into();
        }
    }
}

impl From<Vec<Value>> for Slots {
    fn from(mut all: Vec<Value>) -> Slots {
        if all.capacity() > usize::from(u16::MAX) {
            all.shrink_to_fit();
        }
        if all.capacity() == 0 {
            return Slots::new();
        }
        let mut all = ManuallyDrop::new(all);
        let room = u16::try_from(all.capacity()).expect("so many properties are in a dictionary");
        Slots { len: all.len() as u16, room, far: all.as_mut_ptr() }
    }
}

impl Deref for Slots {
    type Target = [Value];
    #[inline(always)]
    fn deref(&self) -> &[Value] {
        // SAFETY: that many values are there.
        unsafe { std::slice::from_raw_parts(self.start(), self.len as usize) }
    }
}

impl DerefMut for Slots {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Value] {
        // SAFETY: as in `deref`.
        unsafe { std::slice::from_raw_parts_mut(self.start_mut(), self.len as usize) }
    }
}

impl Drop for Slots {
    #[inline(always)]
    fn drop(&mut self) {
        if !self.is_near() {
            if self.room > 0 {
                drop(self.take());
            }
            return;
        }
        for v in self.iter_mut() {
            if v.owns() {
                // SAFETY: it is not used again.
                unsafe { std::ptr::drop_in_place(v) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far() {
        let mut s = Slots::new();
        for i in 0..40 {
            s.push(if i % 3 == 0 { Value::str("text") } else { Value::from(i) });
            assert_eq!(s.len(), i + 1);
            let mut copy = Slots::new();
            copy.copy_all(&s);
            assert!(copy.iter().zip(s.iter()).all(|(a, b)| a.strict_eq(b)));
            assert_eq!(Slots::from(copy.take()).len(), i + 1);
        }
        s[5] = Value::Null;
        assert!(s[5].is_nullish() && s.far() >= 40 * 16);
        s.shrink_to_fit();
        assert_eq!(s.far(), 40 * 16);
        let mut all: Vec<Value> = s.take();
        assert_eq!((s.len(), s.far()), (0, 0));
        let mut many = Slots::new();
        many.fill(&mut all, 20);
        assert_eq!((all.len(), many.len()), (20, 20));
    }

    /// Behind an object, and when it goes somewhere else.
    #[test]
    fn near() {
        use crate::heap::{Flags, Heap};
        use crate::object::Kind;
        use crate::value::Key;
        let mut heap = Heap::new(crate::value::Atoms::new(&[], &[]));
        let before = crate::value::long_texts();
        let text = crate::value::Str::new(&"a text".repeat(50_000));
        let (a, b) = (heap.alloc(None, Kind::Ordinary), heap.alloc(None, Kind::Array(Vec::new())));
        for i in 0..3 {
            heap.put(a, Key::from_number(100 + i), Value::Str(text.clone()), Flags::ALL);
        }
        assert_eq!((heap.get(a).slots.len(), heap.get(a).slots.far()), (3, 0));
        heap.exchange(a, b);
        assert!(heap.get(a).slots.is_empty() && matches!(heap.kind(a), Kind::Array(_)));
        assert_eq!((heap.get(b).slots.len(), heap.get(b).slots.far()), (3, 3 * 16));
        assert!(heap.get(b).slots.iter().all(|v| v.strict_eq(&Value::Str(text.clone()))));
        // It is where it was before, and uses its room again.
        heap.put(a, Key::from_number(100), Value::Null, Flags::ALL);
        assert_eq!((heap.get(a).slots.len(), heap.get(a).slots.far()), (1, 0));
        heap.exchange(a, b);
        for i in 3..9 {
            heap.put(a, Key::from_number(100 + i), Value::Str(text.clone()), Flags::ALL);
        }
        assert!(heap.get(a).slots.len() == 9 && heap.get(a).slots[0].strict_eq(&Value::Str(text.clone())));
        assert!(matches!(heap.get(b).slots[..], [Value::Null]));
        assert!(crate::value::long_texts() > before);
        drop((heap, text));
        assert_eq!(crate::value::long_texts(), before);
    }
}
