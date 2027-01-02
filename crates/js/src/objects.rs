//! The places of all objects of a page. Most of a page are functions, lists
//! and other things without properties of their own, or with more than would
//! fit inside. They get just the object itself, while those with a few
//! properties have room for them right behind it, see `slots`.
//!
//! Both kinds lie in one part of the address space, so the number of an object
//! says where it is, whatever it is.

use crate::heap::Object;
use crate::region::Region;
use crate::slots::Near;
use crate::value::Obj;

/// An object and the room for its first properties. They find each other by
/// their distance, so both always move together.
#[repr(C, align(128))]
struct Roomy {
    object: Option<Object>,
    near: Near,
}

pub struct Objects {
    // Dropped first, as the other one holds the address space.
    roomy: Region<Roomy>,
    plain: Region<Option<Object>>,
    /// The number of the first one with room. They count twice.
    split: u32,
}

/// Places are as large as an object, whatever is in them.
const _: () = assert!(size_of::<Option<Object>>() == 64 && size_of::<Roomy>() == 128);

impl Objects {
    pub fn new() -> Objects {
        let (plain, roomy, distance) = Region::pair();
        Objects { roomy, plain, split: (distance / size_of::<Object>()) as u32 }
    }

    pub fn start(&self) -> usize {
        self.plain.as_ptr() as usize
    }

    /// Whether there is such a place.
    #[inline(always)]
    pub fn is_there(&self, i: u32) -> bool {
        (i as usize) < self.plain.len() || (i.wrapping_sub(self.split) as usize) < self.roomy.len() * 2
    }

    #[inline(always)]
    fn at(&self, i: u32) -> *mut Option<Object> {
        self.plain.as_ptr().cast_mut().wrapping_add(i as usize)
    }

    #[inline(always)]
    pub fn get(&self, i: u32) -> Option<&Object> {
        // SAFETY: there is one, or nothing.
        if self.is_there(i) { unsafe { (*self.at(i)).as_ref() } } else { None }
    }

    #[inline(always)]
    pub fn get_mut(&mut self, i: u32) -> Option<&mut Object> {
        // SAFETY: as in `get`.
        if self.is_there(i) { unsafe { (*self.at(i)).as_mut() } } else { None }
    }

    /// For telling the processor that it will be needed.
    #[inline(always)]
    pub fn address(&self, i: u32) -> *const u8 {
        self.at(i).cast_const().cast()
    }

    /// A new place with nothing in it.
    pub fn add(&mut self, is_roomy: bool) -> u32 {
        if is_roomy {
            self.roomy.push(Roomy { object: None, near: Near::default() });
            self.split + (self.roomy.len() as u32 - 1) * 2
        } else {
            self.plain.push(None);
            assert!(self.plain.len() <= self.split as usize);
            self.plain.len() as u32 - 1
        }
    }

    /// For writing an object into a free place, or looking at a place that is
    /// known to be there.
    #[inline(always)]
    pub fn place(&mut self, i: u32) -> *mut Option<Object> {
        debug_assert!(self.is_there(i));
        self.at(i)
    }

    /// Frees what is there.
    #[inline(always)]
    pub fn clear(&mut self, i: u32) {
        assert!(self.is_there(i));
        // SAFETY: there is one, or nothing. It is dropped where it is.
        unsafe { *self.at(i) = None };
    }

    pub fn is_roomy(&self, i: u32) -> bool {
        i >= self.split
    }

    /// Bytes that an object takes here.
    #[inline(always)]
    pub fn size(&self, i: u32) -> usize {
        if self.is_roomy(i) { size_of::<Roomy>() } else { size_of::<Object>() }
    }

    /// The number of the object at an address, which may be inside of it.
    pub fn number_at(&self, address: usize) -> Option<u32> {
        let i = u32::try_from(address.checked_sub(self.start())? / size_of::<Object>()).ok()?;
        let i = if self.is_roomy(i) { i - (i - self.split) % 2 } else { i };
        self.is_there(i).then_some(i)
    }

    pub fn len(&self) -> usize {
        self.plain.len() + self.roomy.len()
    }

    /// Another number for each, close to each other for lists of bits.
    #[inline(always)]
    pub fn bit(&self, o: Obj) -> u32 {
        if self.is_roomy(o.0) { o.0 - self.split + 1 } else { o.0 * 2 }
    }

    /// The object with this bit, if there is such a place.
    #[inline(always)]
    pub fn of_bit(&self, bit: u32) -> Option<u32> {
        let i = if bit % 2 == 1 { self.split + bit - 1 } else { bit / 2 };
        self.is_there(i).then_some(i)
    }

    /// All bits are below this.
    pub fn bits(&self) -> usize {
        self.plain.len().max(self.roomy.len()) * 2
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Object> {
        self.plain.iter_mut().flatten().chain(self.roomy.iter_mut().filter_map(|r| r.object.as_mut()))
    }

    /// Gives back the memory of empty places at the end.
    pub fn shrink_to_fit(&mut self) {
        while matches!(self.plain.last(), Some(None)) {
            self.plain.pop();
        }
        while self.roomy.last().is_some_and(|r| r.object.is_none()) {
            self.roomy.pop();
        }
        self.plain.shrink_to_fit();
        self.roomy.shrink_to_fit();
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        // Where they are, because properties belong to the place.
        for i in 0..self.plain.len() as u32 {
            self.clear(i);
        }
        for i in 0..self.roomy.len() as u32 {
            self.clear(self.split + i * 2);
        }
    }
}
