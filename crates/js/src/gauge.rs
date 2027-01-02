//! Says how much memory something takes in the whole process, for the page
//! `fastshark://memory`.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Objects of scripts and what belongs to them, without the next three.
pub static OBJECTS: AtomicUsize = AtomicUsize::new(0);
/// What `ArrayBuffer`s hold.
pub static BUFFERS: AtomicUsize = AtomicUsize::new(0);
/// Long texts.
pub static TEXTS: AtomicUsize = AtomicUsize::new(0);
/// What was made since the collector looked for the last time.
pub static GARBAGE: AtomicUsize = AtomicUsize::new(0);
/// The text of scripts.
pub static SOURCES: AtomicUsize = AtomicUsize::new(0);

/// The part that one thing has in such a sum.
pub struct Gauge {
    sum: &'static AtomicUsize,
    own: AtomicUsize,
}

impl Gauge {
    pub fn new(sum: &'static AtomicUsize) -> Gauge {
        Gauge { sum, own: AtomicUsize::new(0) }
    }

    pub fn set(&self, bytes: usize) {
        let old = self.own.swap(bytes, Ordering::Relaxed);
        // Numbers go around, so the order does not matter.
        self.sum.fetch_add(bytes.wrapping_sub(old), Ordering::Relaxed);
    }
}

/// Only its own part: others change the sum at any time.
impl std::fmt::Debug for Gauge {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Gauge({})", self.own.load(Ordering::Relaxed))
    }
}

impl Drop for Gauge {
    fn drop(&mut self) {
        self.set(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        static SUM: AtomicUsize = AtomicUsize::new(0);
        let (a, b) = (Gauge::new(&SUM), Gauge::new(&SUM));
        a.set(10);
        b.set(5);
        a.set(3);
        assert_eq!(SUM.load(Ordering::Relaxed), 8);
        drop(a);
        assert_eq!(SUM.load(Ordering::Relaxed), 5);
    }
}
