//! Pictures in memory that two processes see. Each buffer has two halves: the
//! site draws one while the browser shows the other.

use crate::os;
use fastshark_engine::paint::{Parts, Rect};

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
    /// Where each half is older than the other one.
    stale: [Parts; 2],
    /// There is a picture in the half that is shown.
    drawn: bool,
}

impl Paper {
    pub fn new(id: u32, width: u32, height: u32, handle: u64) -> Option<Paper> {
        let memory = os::Memory::open(handle, bytes(width, height)?)?;
        Some(Paper { memory, id, width, height, next: 0, stale: Default::default(), drawn: false })
    }

    /// Draws into the half that is not shown and returns which one it is.
    /// `changed` is what is different since the last time, or everything. `f`
    /// draws one area; the rest is copied from the other half, `shift` rows
    /// further down.
    pub fn draw(&mut self, changed: Option<&Parts>, shift: i32, mut f: impl FnMut(&mut [u32], u32, u32, Rect)) -> u8 {
        let whole = Rect::new(0, 0, self.width as i32, self.height as i32);
        let all = Parts::from(whole);
        let changed = changed.filter(|_| self.drawn).unwrap_or(&all);
        let half = usize::from(self.next);
        let (width, size) = (self.width as usize, self.width as usize * self.height as usize);
        let (first, second) = self.memory.pixels().split_at_mut(size);
        let (to, from) = if half == 0 { (first, &second[..size]) } else { (&mut second[..size], &*first) };
        let mut stale = std::mem::take(&mut self.stale[half]);
        if shift != 0 && self.drawn && !changed.covers(whole) {
            let rows = (self.height as i32 - shift.saturating_abs()).max(0) as usize * width;
            let (up, down) = ((-shift).max(0) as usize * width, shift.max(0) as usize * width);
            if rows > 0 {
                to[down..down + rows].copy_from_slice(&from[up..up + rows]);
            }
            stale = Parts::default();
            self.stale[1 - half] = whole.into();
        }
        for p in stale.iter().map(|p| p.intersect(whole)) {
            if p.is_empty() || changed.covers(p) {
                continue;
            }
            for y in p.y0 as usize..p.y1 as usize {
                let row = y * width + p.x0 as usize..y * width + p.x1 as usize;
                to[row.clone()].copy_from_slice(&from[row]);
            }
        }
        for p in changed.iter().map(|p| p.intersect(whole)).filter(|p| !p.is_empty()) {
            f(to, self.width, self.height, p);
            self.stale[1 - half].add(p);
        }
        (self.next, self.drawn) = (1 - self.next, true);
        half as u8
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

    #[test]
    fn halves() {
        // Only a site may write, see `Memory::open`.
        let shared = os::Memory::both(bytes(4, 3).expect("size")).expect("memory");
        let mut p =
            Paper { memory: shared, id: 1, width: 4, height: 3, next: 0, stale: Default::default(), drawn: false };
        let mut wanted = [0u32; 12];
        let mut paint = |p: &mut Paper, part: Rect, color: u32| {
            let seen = part.intersect(Rect::new(0, 0, 4, 3));
            for y in seen.y0..seen.y1 {
                (seen.x0..seen.x1).for_each(|x| wanted[(y * 4 + x) as usize] = color);
            }
            let half = p.draw(Some(&part.into()), 0, |to, w, _, r| {
                for y in r.y0..r.y1 {
                    for i in y * w as i32 + r.x0..y * w as i32 + r.x1 {
                        to[i as usize] = if color == 1 { 1 } else { wanted[i as usize] };
                    }
                }
            });
            if color == 1 {
                wanted = [1; 12]; // the first picture is always a whole one
            }
            assert_eq!(p.memory.pixels()[usize::from(half) * 12..][..12], wanted);
        };
        paint(&mut p, Rect::new(0, 0, 1, 1), 1);
        paint(&mut p, Rect::new(1, 1, 2, 1), 2);
        paint(&mut p, Rect::new(3, 0, 1, 3), 3);
        paint(&mut p, Rect::new(-5, 2, 90, 90), 4);
        paint(&mut p, Rect::new(0, 0, 1, 1), 5);
        // One row up, and something new in the last one. Before, there were
        // 5 1 1 3, 1 2 2 3 and 4 4 4 4.
        let last = Rect::new(0, 2, 4, 1);
        let half = p.draw(Some(&last.into()), -1, |to, _, _, r| to[r.y0 as usize * 4..].fill(9));
        assert_eq!(p.memory.pixels()[usize::from(half) * 12..][..12], [1, 2, 2, 3, 4, 4, 4, 4, 9, 9, 9, 9]);
        let half = p.draw(Some(&Rect::new(0, 0, 1, 1).into()), 1, |to, _, _, _| to[0] = 8);
        assert_eq!(p.memory.pixels()[usize::from(half) * 12..][4..12], [1, 2, 2, 3, 4, 4, 4, 4]);
        let half = p.draw(Some(&Rect::new(0, 0, 1, 1).into()), 0, |to, _, _, _| to[0] = 7);
        assert_eq!(p.memory.pixels()[usize::from(half) * 12..][4..12], [1, 2, 2, 3, 4, 4, 4, 4]);
    }
}
