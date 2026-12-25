//! Pictures in memory that two processes see. Each buffer has two halves: the
//! site draws one while the browser shows the other.

use crate::os;
use fastshark_engine::paint::Rect;

/// The browser's end: it only looks.
pub struct Picture {
    memory: os::Memory,
    pub id: u32,
    pub width: u32,
    pub height: u32,
}

/// Largest side of a page area; larger windows stay partly empty.
const MAX_SIDE: u32 = 16_384;

fn bytes(width: u32, height: u32) -> Option<usize> {
    let sane = (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height);
    sane.then(|| width as usize * height as usize * 4 * 2)
}

impl Picture {
    pub fn new(id: u32, width: u32, height: u32) -> Option<Picture> {
        let memory = os::Memory::new(bytes(width, height)?)?;
        Some(Picture { memory, id, width, height })
    }

    pub fn memory(&self) -> &os::Memory {
        &self.memory
    }

    /// Copies one half to an area of a larger picture.
    pub fn copy(&self, half: u8, to: &mut [u32], to_width: usize, area: Rect) {
        self.copy_part(half, to, to_width, area, area);
    }

    /// Fills `to`, which is `width` wide, where the picture lies in it.
    pub fn copy_from(&self, half: u8, to: &mut [u32], width: i32, area: Rect) {
        let from = usize::from(half.min(1)) * self.width as usize * self.height as usize;
        let (x0, x1) = (area.x0.max(0), area.x1.min(width));
        if x0 >= x1 {
            return;
        }
        for y in area.y0.max(0)..area.y1 {
            let at = (y * width + x0) as usize;
            let Some(row) = to.get_mut(at..at + (x1 - x0) as usize) else { return };
            self.memory.read(from + (y - area.y0) as usize * self.width as usize + (x0 - area.x0) as usize, row);
        }
    }

    /// The same, but only what lies in `part` of the larger picture.
    pub fn copy_part(&self, half: u8, to: &mut [u32], to_width: usize, area: Rect, part: Rect) {
        let size = self.width as usize * self.height as usize;
        let from = usize::from(half.min(1)) * size;
        let [left, top, right, bottom] = [area.x0, area.y0, area.x1, area.y1].map(|v| v.max(0) as usize);
        let (x, y) = ((part.x0 - area.x0).max(0) as usize, (part.y0 - area.y0).max(0) as usize);
        let right = right.min(part.x1.max(0) as usize);
        let bottom = bottom.min(part.y1.max(0) as usize);
        let n = right.min(to_width).saturating_sub(left + x).min((self.width as usize).saturating_sub(x));
        if n == 0 {
            return;
        }
        for y in y..bottom.saturating_sub(top).min(self.height as usize) {
            let at = (top + y) * to_width + left + x;
            let Some(row) = to.get_mut(at..at + n) else { return };
            self.memory.read(from + y * self.width as usize + x, row);
        }
    }
}

/// The site's end.
pub struct Paper {
    memory: os::Memory,
    pub id: u32,
    pub width: u32,
    pub height: u32,
    next: u8,
    /// What is not up to date in each half.
    stale: [Rect; 2],
}

const NOTHING: Rect = Rect { x0: 0, y0: 0, x1: 0, y1: 0 };

impl Paper {
    pub fn new(id: u32, width: u32, height: u32, handle: u64) -> Option<Paper> {
        let memory = os::Memory::open(handle, bytes(width, height)?)?;
        let all = Rect::new(0, 0, width as i32, height as i32);
        Some(Paper { memory, id, width, height, next: 0, stale: [all; 2] })
    }

    /// Draws into the half that is not shown and returns which one it is.
    /// `changed` is what is different since the last time, or everything. `f`
    /// also gets the area that it has to draw.
    pub fn draw(&mut self, changed: Option<Rect>, f: impl FnOnce(&mut [u32], u32, u32, Rect)) -> u8 {
        let whole = Rect::new(0, 0, self.width as i32, self.height as i32);
        let changed = changed.map_or(whole, |c| c.intersect(whole));
        for s in &mut self.stale {
            *s = s.union(changed);
        }
        let size = self.width as usize * self.height as usize;
        let half = self.next;
        let all = self.memory.pixels();
        let area = std::mem::replace(&mut self.stale[usize::from(half)], NOTHING);
        f(&mut all[usize::from(half) * size..][..size], self.width, self.height, area);
        self.next = 1 - half;
        half
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying() {
        let p = Picture::new(1, 4, 3).expect("memory");
        let mut out = vec![7u32; 5 * 4];
        p.copy(1, &mut out, 5, Rect { x0: 2, y0: 1, x1: 6, y1: 4 });
        // New memory is empty; what does not fit is left out.
        assert_eq!(out[..7], [7; 7]);
        assert_eq!(out[7..10], [0; 3]);
        let area = Rect { x0: 0, y0: 0, x1: 4, y1: 3 };
        out.fill(7);
        p.copy_part(1, &mut out, 5, area, Rect { x0: 1, y0: 1, x1: 3, y1: 2 });
        assert_eq!((out[5..9].to_vec(), out.iter().filter(|v| **v == 0).count()), (vec![7, 0, 0, 7], 2));
        p.copy_part(1, &mut out, 5, area, Rect { x0: 9, y0: -9, x1: 99, y1: 99 });
        assert!(Picture::new(1, 0, 5).is_none() && Picture::new(1, 100_000, 100_000).is_none());
    }
}
