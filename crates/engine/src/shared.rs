//! Lists whose copies share what has not changed since. Scripts change a
//! document all the time while older versions of it are still being shown, and
//! copying all of it for every change would cost more than anything else.

use std::ops::Index;
use std::sync::Arc;

const PIECE: usize = 256;

/// A list of small things that are changed one by one.
#[derive(Clone, Debug)]
pub struct Pieces<T> {
    /// `PIECE` values each.
    full: Vec<Arc<[T]>>,
    /// The rest.
    tail: Vec<T>,
}

impl<T> Default for Pieces<T> {
    fn default() -> Self {
        Pieces { full: Vec::new(), tail: Vec::new() }
    }
}

impl<T: Copy> Pieces<T> {
    pub fn len(&self) -> usize {
        self.full.len() * PIECE + self.tail.len()
    }

    pub fn push(&mut self, v: T) {
        self.tail.push(v);
        if self.tail.len() == PIECE {
            self.full.push(self.tail.as_slice().into());
            self.tail.clear();
        }
    }

    pub fn at(&mut self, i: usize) -> &mut T {
        let whole = self.full.len();
        match self.full.get_mut(i / PIECE) {
            Some(p) => &mut Arc::make_mut(p)[i % PIECE],
            None => &mut self.tail[i - whole * PIECE],
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.full.iter().flat_map(|p| p.iter()).chain(&self.tail)
    }

    pub fn shrink_to_fit(&mut self) {
        self.full.shrink_to_fit();
        self.tail.shrink_to_fit();
    }

    pub fn memory(&self) -> usize {
        (self.full.len() * PIECE + self.tail.capacity()) * size_of::<T>()
    }
}

impl<T: Copy> Index<usize> for Pieces<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        match self.full.get(i / PIECE) {
            Some(p) => &p[i % PIECE],
            None => &self.tail[i - self.full.len() * PIECE],
        }
    }
}

/// Runs of values that stay together, like the bytes of a text. A run is known
/// by its start, a number with the piece in the upper bits and the place in it
/// in the lower `BITS`.
#[derive(Clone, Debug)]
pub struct Runs<T, const BITS: u32> {
    full: Vec<Arc<[T]>>,
    tail: Vec<T>,
    len: usize,
}

impl<T, const BITS: u32> Default for Runs<T, BITS> {
    fn default() -> Self {
        Runs { full: Vec::new(), tail: Vec::new(), len: 0 }
    }
}

impl<T: Copy, const BITS: u32> Runs<T, BITS> {
    const LARGEST: usize = 1 << BITS;

    /// All values together.
    pub fn len(&self) -> usize {
        self.len
    }

    fn split(start: u32) -> (usize, usize) {
        ((start >> BITS) as usize, start as usize & (Self::LARGEST - 1))
    }

    /// Makes sure that a run of this length starts in the last piece.
    fn prepare(&mut self, count: usize) -> u32 {
        if !self.tail.is_empty() && self.tail.len() + count > Self::LARGEST {
            self.full.push(self.tail.as_slice().into());
            self.tail.clear();
        }
        ((self.full.len() as u32) << BITS) + self.tail.len() as u32
    }

    pub fn push(&mut self, run: &[T]) -> u32 {
        let start = self.prepare(run.len());
        self.tail.extend_from_slice(run);
        self.len += run.len();
        start
    }

    /// Adds to a run if nothing comes after it.
    pub fn extend(&mut self, start: u32, count: usize, more: &[T]) -> bool {
        let (piece, at) = Self::split(start);
        let is_last = piece == self.full.len() && at + count == self.tail.len();
        if is_last {
            self.tail.extend_from_slice(more);
            self.len += more.len();
        }
        is_last
    }

    /// A copy of a run at the end.
    pub fn repeat(&mut self, start: u32, count: usize) -> u32 {
        let run = self.get(start, count).to_vec();
        self.push(&run)
    }

    #[inline]
    pub fn get(&self, start: u32, count: usize) -> &[T] {
        let (piece, at) = Self::split(start);
        &self.full.get(piece).map_or(&self.tail[..], |p| p)[at..at + count]
    }

    pub fn get_mut(&mut self, start: u32, count: usize) -> &mut [T] {
        let (piece, at) = Self::split(start);
        let all = match self.full.get_mut(piece) {
            Some(p) => Arc::make_mut(p),
            None => &mut self.tail[..],
        };
        &mut all[at..at + count]
    }

    pub fn shrink_to_fit(&mut self) {
        self.full.shrink_to_fit();
        self.tail.shrink_to_fit();
    }

    pub fn memory(&self) -> usize {
        (self.len + self.tail.capacity() - self.tail.len()) * size_of::<T>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_do_not_notice() {
        let mut a: Pieces<usize> = Pieces::default();
        (0..1000).for_each(|i| a.push(i));
        let b = a.clone();
        *a.at(3) = 7;
        *a.at(999) = 8;
        assert_eq!((a[3], b[3], a[999], b[999], a.len()), (7, 3, 8, 999, 1000));
        assert!(b.iter().copied().eq(0..1000));
        assert!(Arc::ptr_eq(&a.full[1], &b.full[1]) && !Arc::ptr_eq(&a.full[0], &b.full[0]));
    }

    #[test]
    fn runs_stay_together() {
        let mut r: Runs<u8, 4> = Runs::default();
        let texts: Vec<Vec<u8>> = (0..60).map(|i| vec![i as u8; i % 40]).collect();
        let starts: Vec<u32> = texts.iter().map(|t| r.push(t)).collect();
        assert!(texts.iter().zip(&starts).all(|(t, s)| r.get(*s, t.len()) == t));
        assert_eq!(r.len(), texts.iter().map(Vec::len).sum::<usize>());
        let old = r.clone();
        let last = starts[59];
        assert!(r.extend(last, 19, b"more") && !r.extend(starts[5], 5, b"x"));
        assert_eq!(&r.get(last, 23)[19..], b"more");
        r.get_mut(starts[5], 5)[0] = 99;
        assert_eq!((old.get(starts[5], 5)[0], r.get(starts[5], 5)[0]), (5, 99));
        let copy = r.repeat(starts[30], 30);
        assert_eq!(r.get(copy, 30), &texts[30][..]);
    }
}
