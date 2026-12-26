//! The properties of an object: a list whose first few values are inside of
//! the object itself. Most objects have no more than that. So they are made
//! and freed without asking for memory, and reading a property does not have
//! to wait for another part of it.

use crate::value::Value;
use std::mem::{ManuallyDrop, MaybeUninit, offset_of};
use std::ops::{Deref, DerefMut};

/// How many are inside.
pub const NEAR: usize = 4;

#[repr(C)]
pub struct Slots {
    len: u32,
    /// Never less than `NEAR`; they are elsewhere if it is more.
    room: u32,
    data: Data,
}

#[repr(C)]
union Data {
    near: ManuallyDrop<[MaybeUninit<Value>; NEAR]>,
    far: *mut Value,
}

impl Slots {
    pub(crate) const LEN: usize = offset_of!(Slots, len);
    pub(crate) const ROOM: usize = offset_of!(Slots, room);
    /// Where the values are, or the address of them.
    pub(crate) const DATA: usize = offset_of!(Slots, data);

    #[inline(always)]
    pub fn new() -> Slots {
        let near = ManuallyDrop::new([const { MaybeUninit::uninit() }; NEAR]);
        Slots { len: 0, room: NEAR as u32, data: Data { near } }
    }

    #[inline(always)]
    pub fn with_capacity(n: usize) -> Slots {
        let mut s = Slots::new();
        if n > NEAR {
            s.grow(n);
        }
        s
    }

    /// Makes an empty one at a place where nothing was.
    ///
    /// # Safety
    /// A place for one.
    #[inline(always)]
    pub(crate) unsafe fn begin(to: *mut Slots, room: usize) {
        // SAFETY: the caller's promise. The values need no beginning.
        unsafe {
            (&raw mut (*to).len).write(0);
            (&raw mut (*to).room).write(NEAR as u32);
            if room > NEAR {
                (*to).grow(room);
            }
        }
    }

    /// Moves the last `n` values of a list to where there is nothing yet.
    #[inline(always)]
    pub(crate) fn fill(&mut self, all: &mut Vec<Value>, n: usize) {
        assert!(self.len == 0 && all.len() >= n);
        if self.room < n as u32 {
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
        self.len = n as u32;
    }

    #[inline(always)]
    fn is_near(&self) -> bool {
        self.room as usize <= NEAR
    }

    #[inline(always)]
    fn start(&self) -> *const Value {
        // SAFETY: `room` tells which of them it is.
        unsafe { if self.is_near() { (&raw const self.data.near).cast() } else { self.data.far } }
    }

    #[inline(always)]
    fn start_mut(&mut self) -> *mut Value {
        // SAFETY: as in `start`.
        unsafe { if self.is_near() { (&raw mut self.data.near).cast() } else { self.data.far } }
    }

    /// Bytes outside of the object.
    pub fn far(&self) -> usize {
        if self.is_near() { 0 } else { self.room as usize * size_of::<Value>() }
    }

    /// Takes everything out.
    pub fn into_vec(mut self) -> Vec<Value> {
        let n = self.len as usize;
        if !self.is_near() {
            // SAFETY: that is where it came from, see `grow`.
            let all = unsafe { Vec::from_raw_parts(self.data.far, n, self.room as usize) };
            (self.len, self.room) = (0, NEAR as u32);
            return all;
        }
        self.len = 0;
        // SAFETY: there are that many, and nobody else has them any more.
        (0..n).map(|i| unsafe { self.start().add(i).read() }).collect()
    }

    /// Makes room for `n` in all.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, n: usize) {
        let mut all = std::mem::take(self).into_vec();
        all.reserve_exact(n - all.len());
        *self = Slots::keep(all);
    }

    fn keep(all: Vec<Value>) -> Slots {
        let mut all = ManuallyDrop::new(all);
        debug_assert!(all.capacity() > NEAR);
        Slots { len: all.len() as u32, room: all.capacity() as u32, data: Data { far: all.as_mut_ptr() } }
    }

    /// Copies a value to the end, or takes it from where it is.
    ///
    /// # Safety
    /// `from` is a value outside of this list.
    #[inline(always)]
    pub(crate) unsafe fn push_from(&mut self, from: *const Value, takes: bool) {
        if self.len == self.room {
            self.grow((self.room as usize * 2).max(NEAR * 2));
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
            self.grow((self.room as usize * 2).max(NEAR * 2));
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

    pub fn shrink_to_fit(&mut self) {
        if !self.is_near() && self.len < self.room {
            let mut all = std::mem::take(self).into_vec();
            all.shrink_to_fit();
            *self = all.into();
        }
    }
}

impl Default for Slots {
    fn default() -> Slots {
        Slots::new()
    }
}

impl From<Vec<Value>> for Slots {
    fn from(all: Vec<Value>) -> Slots {
        if all.capacity() > NEAR && all.len() > NEAR {
            return Slots::keep(all);
        }
        let mut s = Slots::new();
        all.into_iter().for_each(|v| s.push(v));
        s
    }
}

impl Clone for Slots {
    #[inline]
    fn clone(&self) -> Slots {
        let mut s = Slots::with_capacity(self.len());
        // SAFETY: there is room for all of them.
        unsafe {
            let to = s.start_mut();
            for (i, v) in self.iter().enumerate() {
                Value::copy_to(v, to.add(i));
                s.len += 1;
            }
        }
        s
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
            // SAFETY: that is where it came from, and it is not used again.
            drop(unsafe { Vec::from_raw_parts(self.data.far, self.len as usize, self.room as usize) });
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
    fn near_and_far() {
        let mut s = Slots::new();
        for i in 0..40 {
            s.push(if i % 3 == 0 { Value::str("text") } else { Value::from(i) });
            assert_eq!(s.len(), i + 1);
            let copy = s.clone();
            assert!(copy.iter().zip(s.iter()).all(|(a, b)| a.strict_eq(b)));
            assert_eq!(Slots::from(copy.into_vec()).len(), i + 1);
        }
        s[5] = Value::Null;
        assert!(s[5].is_nullish() && s.far() > 0);
        s.shrink_to_fit();
        let mut all: Vec<Value> = s.into_vec();
        let (mut few, mut many) = (Slots::new(), Slots::new());
        few.fill(&mut all, 3);
        assert_eq!((all.len(), few.len(), few.far()), (37, 3, 0));
        many.fill(&mut all, 20);
        assert_eq!((all.len(), many.len()), (17, 20));
    }
}
