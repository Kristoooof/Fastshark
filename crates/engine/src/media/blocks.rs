//! The allocator of the program. Small things, of which scripts and pages
//! have millions, come from mimalloc, which is several times as fast as the
//! systems are. The rest comes from the system.
//!
//! There is also memory for pictures of films. Each one takes some megabytes, and systems
//! give out such blocks page by page, filled with zeros, and take them back at
//! once. For thirty pictures a second that costs as much as half of the
//! decoding, so while a film plays the last blocks are kept for the next ones.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const SMALLEST: usize = 256 << 10;
const LARGEST: usize = 16 << 20;
/// All kept blocks together, or two if they are larger.
const LIMIT: usize = 12 << 20;

/// The allocator of the program.
pub struct Blocks;

/// Up to this size things are small.
const SMALL: usize = 1024;

fn is_small(l: &Layout) -> bool {
    l.size() <= SMALL && l.align() <= 16
}

/// Prefers little memory over the last bit of speed. To be called before
/// threads start.
pub fn save_memory() {
    use libmimalloc_sys as mi;
    let options = [
        // Free pages go back at once, and none are taken ahead of time.
        (mi::mi_option_purge_delay, 0),
        (mi::mi_option_arena_eager_commit, 0),
        // Huge pages count as a whole, however little of them is in use.
        (mi::mi_option_allow_thp, 0),
    ];
    // SAFETY: only sets numbers.
    options.into_iter().for_each(|(o, v)| unsafe { mi::mi_option_set(o, v) });
}

/// Gives back what small things have left behind on this thread.
pub fn tidy() {
    // SAFETY: may be called at any time.
    unsafe { libmimalloc_sys::mi_collect(true) };
}

/// Films that play now.
static PLAYING: AtomicUsize = AtomicUsize::new(0);
static KEPT: Mutex<Kept> = Mutex::new(Kept { bytes: 0, all: [(0, 0); 24] });

struct Kept {
    bytes: usize,
    /// Address and size; nothing where the size is zero.
    all: [(usize, usize); 24],
}

/// The usual alignment only, so that any block fits any wish of its size.
fn is_large(l: &Layout) -> bool {
    l.align() <= 16 && (SMALLEST..=LARGEST).contains(&l.size()) && PLAYING.load(Ordering::Relaxed) > 0
}

fn plain(size: usize) -> Option<Layout> {
    Layout::from_size_align(size, 16).ok()
}

fn take(size: usize) -> Option<*mut u8> {
    let mut k = KEPT.try_lock().ok()?;
    let b = k.all.iter_mut().find(|b| b.1 == size)?;
    let at = std::mem::take(b).0;
    k.bytes -= size;
    Some(at as *mut u8)
}

fn keep(at: *mut u8, size: usize) -> bool {
    let Ok(mut k) = KEPT.try_lock() else { return false };
    if k.bytes + size > LIMIT.max(size * 2) {
        return false;
    }
    let Some(free) = k.all.iter_mut().find(|b| b.1 == 0) else { return false };
    *free = (at as usize, size);
    k.bytes += size;
    true
}

/// Gives everything back to the system.
pub fn release() {
    let all = match KEPT.try_lock() {
        Ok(mut k) if k.bytes > 0 => {
            k.bytes = 0;
            std::mem::take(&mut k.all)
        }
        _ => return,
    };
    for (at, size) in all.into_iter().filter(|b| b.1 > 0) {
        if let Some(l) = plain(size) {
            // SAFETY: the block came from the system and nobody else has it.
            unsafe { System.dealloc(at as *mut u8, l) };
        }
    }
}

/// While it lives, blocks are kept.
pub struct Playing;

impl Playing {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Playing {
        PLAYING.fetch_add(1, Ordering::Relaxed);
        Playing
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if PLAYING.fetch_sub(1, Ordering::Relaxed) == 1 {
            release();
        }
    }
}

// SAFETY: all blocks come from one of two allocators, with the size they are
// asked for. A kept block belongs to nobody until it is given out once.
unsafe impl GlobalAlloc for Blocks {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if is_small(&l) {
            // SAFETY: any size up to `SMALL` is fine. From 16 bytes on they
            // are aligned to 16, and smaller ones to 8.
            return unsafe {
                if l.align() <= 8 || l.size() >= 16 {
                    libmimalloc_sys::mi_malloc_small(l.size()).cast()
                } else {
                    libmimalloc_sys::mi_malloc_aligned(l.size(), l.align()).cast()
                }
            };
        }
        if is_large(&l)
            && let Some(p) = take(l.size())
        {
            return p;
        }
        // SAFETY: the caller's promise.
        unsafe { System.alloc(l) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if is_small(&l) {
            // SAFETY: as above.
            return unsafe { libmimalloc_sys::mi_zalloc_aligned(l.size(), l.align()) }.cast();
        }
        if is_large(&l)
            && let Some(p) = take(l.size())
        {
            // SAFETY: a block of this size that is ours.
            unsafe { p.write_bytes(0, l.size()) };
            return p;
        }
        // SAFETY: the caller's promise.
        unsafe { System.alloc_zeroed(l) }
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if is_small(&l) {
            // SAFETY: by its size it came from there.
            return unsafe { libmimalloc_sys::mi_free(p.cast()) };
        }
        if !(is_large(&l) && keep(p, l.size())) {
            // SAFETY: the caller's promise; kept blocks are not given back.
            unsafe { System.dealloc(p, l) }
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let Ok(new) = Layout::from_size_align(size, l.align()) else { return std::ptr::null_mut() };
        // SAFETY: the caller's promise. Where a block comes from only depends
        // on its size, so it has to move when it stops being small.
        unsafe {
            match (is_small(&l), is_small(&new)) {
                (true, true) => libmimalloc_sys::mi_realloc_aligned(p.cast(), size, l.align()).cast(),
                (false, false) => System.realloc(p, l, size),
                _ => {
                    let to = self.alloc(new);
                    if !to.is_null() {
                        std::ptr::copy_nonoverlapping(p, to, l.size().min(size));
                        self.dealloc(p, l);
                    }
                    to
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_aligned() {
        for size in 1..200 {
            for align in [1, 2, 4, 8, 16] {
                let l = Layout::from_size_align(size, align).expect("layout");
                // SAFETY: used as an allocator should be.
                unsafe {
                    let all: Vec<*mut u8> = (0..20).map(|_| Blocks.alloc(l)).collect();
                    assert!(all.iter().all(|p| (*p as usize).is_multiple_of(align)), "{l:?}");
                    all.into_iter().for_each(|p| Blocks.dealloc(p, l));
                }
            }
        }
    }

    #[test]
    fn sizes_change() {
        let l = |n| Layout::from_size_align(n, 8).expect("layout");
        // SAFETY: used as an allocator should be.
        unsafe {
            let mut p = Blocks.alloc(l(10));
            p.write_bytes(5, 10);
            let mut old = 10;
            for n in [100, 5000, 600, SMALL, SMALL + 1, 1 << 20, 16] {
                p = Blocks.realloc(p, l(old), n);
                assert!((0..10).all(|i| *p.add(i) == 5));
                old = n;
            }
            Blocks.dealloc(p, l(old));
        }
    }

    #[test]
    fn blocks_come_back() {
        // A size that no film of another test has. They may also be using the
        // blocks at the same moment, and then these are not kept.
        let l = Layout::from_size_align((1 << 20) + 48, 8).expect("layout");
        let playing = Playing::new();
        // SAFETY: used as an allocator should be.
        let same = (0..50).filter(|_| unsafe {
            let a = Blocks.alloc(l);
            a.write_bytes(7, l.size());
            Blocks.dealloc(a, l);
            let b = Blocks.alloc_zeroed(l);
            assert_eq!((*b, *b.add(l.size() - 1)), (0, 0));
            Blocks.dealloc(b, l);
            a == b
        });
        assert!(same.count() > 0);
        // SAFETY: as above.
        unsafe {
            let all: Vec<*mut u8> = (0..40).map(|_| Blocks.alloc(l)).collect();
            all.into_iter().for_each(|p| Blocks.dealloc(p, l));
            assert!(KEPT.lock().expect("lock").bytes <= LIMIT);
        }
        drop(playing);
        release();
        assert!(KEPT.lock().expect("lock").all.iter().all(|b| b.1 != l.size()));
    }
}
