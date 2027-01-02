//! A list that never moves. It has a part of the address space for itself, and
//! memory only for as much of it as is needed. So it grows without copying
//! anything, which matters for the hundreds of thousands of objects of a page.

use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;

/// Address space for each. Nothing of it costs memory until it is used.
const SPACE: usize = 4 << 30;
const STEP: usize = 64 << 10;

/// The layout is known to machine code.
#[repr(C)]
pub struct Region<T> {
    start: NonNull<T>,
    len: usize,
    /// Bytes that have memory, and bytes of address space.
    ready: usize,
    space: usize,
    /// What is given back at the end, which may be more than that.
    whole: Option<(NonNull<u8>, usize)>,
}

impl<T> Region<T> {
    pub fn new() -> Region<T> {
        let mut space = SPACE;
        loop {
            if let Some(start) = os::reserve(space) {
                return Region { start: start.cast(), len: 0, ready: 0, space, whole: Some((start, space)) };
            }
            // Somebody has set a limit.
            space /= 2;
            assert!(space >= STEP, "no address space left");
        }
    }

    /// Two of them in the same part of the address space, and how many bytes
    /// are between them. The first one has to live longer than the second.
    pub fn pair<B>() -> (Region<T>, Region<B>, usize) {
        let mut space = SPACE;
        loop {
            if let Some(start) = os::reserve(space * 2) {
                // SAFETY: both halves are in there.
                let middle = unsafe { start.add(space) };
                let second = Region { start: middle.cast(), len: 0, ready: 0, space, whole: None };
                let whole = Some((start, space * 2));
                return (Region { start: start.cast(), len: 0, ready: 0, space, whole }, second, space);
            }
            space /= 2;
            assert!(space >= STEP, "no address space left");
        }
    }

    #[inline]
    pub fn push(&mut self, v: T) {
        if (self.len + 1) * size_of::<T>() > self.ready {
            self.grow();
        }
        // SAFETY: there is memory for one more now.
        unsafe { self.start.add(self.len).write(v) };
        self.len += 1;
    }

    #[cold]
    fn grow(&mut self) {
        // More at once when there is much already, but never very much.
        let step = (self.ready / 8).next_multiple_of(STEP).clamp(STEP, 4 << 20);
        let step = step.min(self.space - self.ready);
        assert!(step >= size_of::<T>(), "too many objects");
        // SAFETY: a part of our space that has no memory yet.
        let done = unsafe { os::commit(self.start.cast::<u8>().add(self.ready), step) };
        assert!(done, "no memory left");
        self.ready += step;
    }

    pub fn pop(&mut self) -> Option<T> {
        self.len = self.len.checked_sub(1)?;
        // SAFETY: the last one, which is not used any more.
        Some(unsafe { self.start.add(self.len).read() })
    }

    /// Gives memory back that is not in use.
    pub fn shrink_to_fit(&mut self) {
        let needed = (self.len * size_of::<T>()).next_multiple_of(STEP);
        if needed < self.ready {
            // SAFETY: whole pages behind the last value.
            unsafe { os::decommit(self.start.cast::<u8>().add(needed), self.ready - needed) };
            self.ready = needed;
        }
    }

    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.ready / size_of::<T>()
    }
}

impl<T> Default for Region<T> {
    fn default() -> Self {
        Region::new()
    }
}

impl<T> Deref for Region<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        // SAFETY: that many have been written.
        unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.len) }
    }
}

impl<T> DerefMut for Region<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: as above, and nobody else refers to them.
        unsafe { std::slice::from_raw_parts_mut(self.start.as_ptr(), self.len) }
    }
}

impl<T> Drop for Region<T> {
    fn drop(&mut self) {
        while self.pop().is_some() {}
        if let Some((start, space)) = self.whole {
            os::release(start, space);
        }
    }
}

#[cfg(unix)]
mod os {
    use rustix::mm::{Advice, MapFlags, MprotectFlags, ProtFlags, madvise, mmap_anonymous, mprotect, munmap};
    use std::ptr::{NonNull, null_mut};

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        // SAFETY: a new mapping at a place that the system chooses.
        let at =
            unsafe { mmap_anonymous(null_mut(), bytes, ProtFlags::empty(), MapFlags::PRIVATE | MapFlags::NORESERVE) };
        NonNull::new(at.ok()?.cast())
    }

    /// # Safety
    /// Whole pages of a reserved space.
    pub unsafe fn commit(at: NonNull<u8>, bytes: usize) -> bool {
        // SAFETY: the promise of the caller.
        unsafe { mprotect(at.as_ptr().cast(), bytes, MprotectFlags::READ | MprotectFlags::WRITE) }.is_ok()
    }

    /// # Safety
    /// Whole pages of a reserved space, with nothing in them.
    pub unsafe fn decommit(at: NonNull<u8>, bytes: usize) {
        // SAFETY: the promise of the caller.
        unsafe {
            #[cfg(target_os = "linux")]
            let _ = madvise(at.as_ptr().cast(), bytes, Advice::LinuxDontNeed);
            #[cfg(not(target_os = "linux"))]
            let _ = madvise(at.as_ptr().cast(), bytes, Advice::Normal);
            let _ = mprotect(at.as_ptr().cast(), bytes, MprotectFlags::empty());
        }
    }

    pub fn release(at: NonNull<u8>, bytes: usize) {
        // SAFETY: the whole mapping, which nobody uses any more.
        let _ = unsafe { munmap(at.as_ptr().cast(), bytes) };
    }
}

#[cfg(windows)]
mod os {
    use std::ptr::{NonNull, null};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        // SAFETY: a new region at a place that the system chooses.
        NonNull::new(unsafe { VirtualAlloc(null(), bytes, MEM_RESERVE, PAGE_NOACCESS) }.cast())
    }

    /// # Safety
    /// Whole pages of a reserved space.
    pub unsafe fn commit(at: NonNull<u8>, bytes: usize) -> bool {
        // SAFETY: the promise of the caller.
        !unsafe { VirtualAlloc(at.as_ptr().cast(), bytes, MEM_COMMIT, PAGE_READWRITE) }.is_null()
    }

    /// # Safety
    /// Whole pages of a reserved space, with nothing in them.
    pub unsafe fn decommit(at: NonNull<u8>, bytes: usize) {
        // SAFETY: the promise of the caller.
        unsafe { VirtualFree(at.as_ptr().cast(), bytes, MEM_DECOMMIT) };
    }

    pub fn release(at: NonNull<u8>, _: usize) {
        // SAFETY: the whole region, which nobody uses any more.
        unsafe { VirtualFree(at.as_ptr().cast(), 0, MEM_RELEASE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn grows_and_shrinks() {
        let counted = Rc::new(());
        let mut r = Region::new();
        for i in 0..100_000u64 {
            r.push((i, counted.clone()));
        }
        let first = std::ptr::from_ref(&r[0]);
        assert!(r.iter().enumerate().all(|(i, v)| v.0 == i as u64));
        while r.len() > 10 {
            r.pop();
        }
        r.shrink_to_fit();
        assert!(r.capacity() < 10_000);
        for i in 10..50_000 {
            r.push((i, counted.clone()));
        }
        assert_eq!((std::ptr::from_ref(&r[0]), r[49_999].0, r[9].0), (first, 49_999, 9));
        assert_eq!(Rc::strong_count(&counted), 50_001);
        drop(r);
        assert_eq!(Rc::strong_count(&counted), 1);
    }
}
