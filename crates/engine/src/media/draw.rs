//! Pictures of a film on the page: scaled and turned into colours in one go,
//! row by row, straight into the place where they are shown.

use super::codec::Picture;
use crate::paint::Rect;

/// Positions of the pixels of one line between those of the source.
struct Steps {
    /// Index of the left neighbour, and how far it is to the right one (of 256).
    at: Vec<(u32, u16)>,
    /// First and last column that is needed.
    from: usize,
    to: usize,
    /// Every pixel is exactly one of the source.
    exact: bool,
}

/// Where the middle of pixel `i` of `n` lies in `size` source pixels.
fn place(i: i32, n: i32, size: usize) -> (usize, u16) {
    let v = ((2 * i64::from(i) + 1) * size as i64 * 128 / i64::from(n.max(1)) - 128).max(0);
    let at = ((v >> 8) as usize).min(size - 1);
    (at, if at + 1 < size { (v & 255) as u16 } else { 0 })
}

impl Steps {
    fn new(from: i32, to: i32, n: i32, size: usize) -> Steps {
        let at: Vec<(u32, u16)> = (from..to).map(|i| place(i, n, size)).map(|(at, part)| (at as u32, part)).collect();
        let first = at.first().map_or(0, |a| a.0 as usize);
        let last = at.last().map_or(0, |a| a.0 as usize);
        let exact = at.iter().enumerate().all(|(i, a)| a.0 as usize == first + i && a.1 == 0);
        let at = at.into_iter().map(|(a, p)| (a - first as u32, p)).collect();
        Steps { at, from: first, to: (last + 1).min(size - 1), exact }
    }

    /// One line between two rows of a plane, `part` of 256 towards the second.
    #[inline(always)]
    fn line(&self, plane: &[u8], stride: usize, (row, part): (usize, u16), mixed: &mut Vec<u16>, out: &mut [u16]) {
        let a = &plane[row * stride + self.from..][..self.to + 1 - self.from];
        mixed.clear();
        if part == 0 {
            mixed.extend(a.iter().map(|a| u16::from(*a) << 8));
        } else {
            let b = &plane[(row + 1) * stride + self.from..][..a.len()];
            mixed.extend(a.iter().zip(b).map(|(a, b)| u16::from(*a) * (256 - part) + u16::from(*b) * part));
        }
        if self.exact {
            out.iter_mut().zip(mixed.iter()).for_each(|(o, m)| *o = m >> 8);
            return;
        }
        // One more, so that the last pixel has a right neighbour.
        mixed.push(mixed.last().copied().unwrap_or(0));
        for (o, (at, part)) in out.iter_mut().zip(&self.at) {
            let at = (*at as usize).min(mixed.len() - 2);
            let (l, r) = (u32::from(mixed[at]), u32::from(mixed[at + 1]));
            *o = ((l * u32::from(256 - part) + r * u32::from(*part)) >> 16) as u16;
        }
    }
}

/// Factors with 13 bits after the point: brightness, red, both of green, blue.
fn factors(p: &Picture) -> ([i32; 5], i32) {
    // Without a word about it, small films are old television.
    let matrix = p.colors.matrix.unwrap_or(2);
    let (kr, kb) = match matrix {
        1 => (0.2126, 0.0722),
        9 | 10 => (0.2627, 0.0593),
        4..=6 => (0.299, 0.114),
        _ if p.height >= 720 => (0.2126, 0.0722),
        _ => (0.299, 0.114f32),
    };
    let kg = 1.0 - kr - kb;
    let (y, c) = if p.colors.full { (1.0, 1.0) } else { (255.0 / 219.0, 255.0 / 224.0) };
    let (r, b) = (2.0 * (1.0 - kr) * c, 2.0 * (1.0 - kb) * c);
    let all = [y, r, 2.0 * (1.0 - kb) * kb / kg * c, 2.0 * (1.0 - kr) * kr / kg * c, b];
    (all.map(|v: f32| (v * 8192.0).round() as i32), if p.colors.full { 0 } else { 16 })
}

/// Draws a picture that fills `to`, but only inside of `clip`, which lies in
/// the pixels. They get `alpha` on top of the colour.
pub fn draw(p: &Picture, to: Rect, clip: Rect, (pixels, width): (&mut [u32], usize), alpha: u32) {
    // A whole screen with four times the usual pixels takes one core too long.
    const ENOUGH: usize = 1 << 20;
    let (w, h) = ((clip.x1 - clip.x0).max(0) as usize, (clip.y1 - clip.y0).max(0) as usize);
    let parts = (w * h / ENOUGH).min(std::thread::available_parallelism().map_or(1, |n| n.get().min(6)));
    if parts < 3 || clip.y0 < 0 {
        return draw_part(p, to, clip, (pixels, width), alpha);
    }
    let rows = h.div_ceil(parts);
    let Some(below) = pixels.get_mut(clip.y0 as usize * width..) else { return };
    std::thread::scope(|s| {
        for (i, own) in below.chunks_mut(rows * width).enumerate().take(parts) {
            let top = clip.y0 + (i * rows) as i32;
            let end = (top + rows as i32).min(clip.y1);
            let part = Rect { y0: 0, y1: end - top, ..clip };
            s.spawn(move || draw_part(p, to.moved(0, -top), part, (own, width), alpha));
        }
    });
}

fn draw_part(p: &Picture, to: Rect, clip: Rect, out: (&mut [u32], usize), alpha: u32) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor can do it.
        return unsafe { draw_wide(p, to, clip, out, alpha) };
    }
    draw_any(p, to, clip, out, alpha);
}

/// The same, but compiled for processors of the last ten years.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn draw_wide(p: &Picture, to: Rect, clip: Rect, out: (&mut [u32], usize), alpha: u32) {
    draw_any(p, to, clip, out, alpha);
}

#[inline(always)]
fn draw_any(p: &Picture, to: Rect, clip: Rect, (pixels, width): (&mut [u32], usize), alpha: u32) {
    let area = to.intersect(clip);
    if area.is_empty() || p.width == 0 || p.height == 0 {
        return;
    }
    let (w, h) = (to.x1 - to.x0, to.y1 - to.y0);
    let n = (area.x1 - area.x0) as usize;
    let (cw, ch) = (p.width.div_ceil(1 << p.shared.0), p.height.div_ceil(1 << p.shared.1));
    let columns = [p.width, cw].map(|size| Steps::new(area.x0 - to.x0, area.x1 - to.x0, w, size));
    let ([fy, fr, fgu, fgv, fb], black) = factors(p);
    let bright = super::hdr::Map::of(p.colors.transfer);
    let mut lines = [vec![0u16; n], vec![0; n], vec![0; n]];
    let mut mixed = Vec::with_capacity(p.width + 2);
    let mut last = None;
    for y in area.y0..area.y1 {
        let at = place(y - to.y0, h, p.height);
        columns[0].line(&p.planes[0], p.strides[0], at, &mut mixed, &mut lines[0]);
        let at = place(y - to.y0, h, ch);
        if last != Some(at) {
            for (i, line) in lines.iter_mut().enumerate().skip(1) {
                columns[1].line(&p.planes[i], p.strides[i], at, &mut mixed, line);
            }
            last = Some(at);
        }
        let [ly, lu, lv] = &lines;
        let start = y as usize * width;
        let out = &mut pixels[start + area.x0 as usize..start + area.x1 as usize];
        for (((o, y), u), v) in out.iter_mut().zip(ly).zip(lu).zip(lv) {
            let y = (i32::from(*y) - black) * fy + 4096;
            let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
            let r = ((y + v * fr) >> 13).clamp(0, 255) as u32;
            let g = ((y - u * fgu - v * fgv) >> 13).clamp(0, 255) as u32;
            let b = ((y + u * fb) >> 13).clamp(0, 255) as u32;
            *o = alpha | r << 16 | g << 8 | b;
        }
        if let Some(m) = bright {
            m.apply(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Colors;
    use super::*;

    fn plain(w: usize, h: usize, yuv: [u8; 3]) -> Picture {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let planes = [vec![yuv[0]; w * h], vec![yuv[1]; cw * ch], vec![yuv[2]; cw * ch]];
        Picture { width: w, height: h, planes, strides: [w, cw, cw], shared: (1, 1), colors: Colors::default() }
    }

    fn drawn(p: &Picture, to: Rect, clip: Rect) -> Vec<u32> {
        let mut out = vec![0xFF_FFFF_u32; 40 * 40];
        draw(p, to, clip, (&mut out, 40), 0);
        out
    }

    #[test]
    fn colours_and_places() {
        // Red in the way of old television.
        let red = plain(17, 9, [81, 90, 240]);
        let out = drawn(&red, Rect::new(-5, 3, 60, 20), Rect::new(0, 0, 30, 10));
        let near = |c: u32, want: [i32; 3]| (0..3).all(|i| ((c >> (16 - 8 * i) & 255) as i32 - want[i]).abs() <= 2);
        assert!(near(out[3 * 40], [255, 0, 0]) && near(out[9 * 40 + 29], [255, 0, 0]), "{:06x}", out[3 * 40]);
        assert_eq!((out[2 * 40], out[10 * 40], out[3 * 40 + 30]), (0xFF_FFFF, 0xFF_FFFF, 0xFF_FFFF));
        let white = drawn(&plain(1, 1, [235, 128, 128]), Rect::new(0, 0, 40, 40), Rect::new(0, 0, 40, 40));
        assert!(white.iter().all(|p| *p == 0xFF_FFFF));
    }

    /// Large pictures are drawn by several at once, without anybody seeing it.
    #[test]
    fn parts_fit_together() {
        let (w, h) = (2200, 1700);
        let ramp = |w: usize, h: usize| (0..w * h).map(|i| (i % w * 7 + i / w * 3) as u8).collect::<Vec<_>>();
        let planes = [ramp(300, 200), ramp(150, 100), ramp(150, 100)];
        let p =
            Picture { width: 300, height: 200, planes, strides: [300, 150, 150], shared: (1, 1), ..Picture::default() };
        for clip in [Rect::new(0, 0, w, h), Rect::new(7, 13, w - 30, h - 13)] {
            let to = Rect::new(-9, -5, w + 40, h + 21);
            let (mut one, mut many) = (vec![5u32; (w * h) as usize], vec![5u32; (w * h) as usize]);
            draw_part(&p, to, clip, (&mut one, w as usize), 0xFF00_0000);
            draw(&p, to, clip, (&mut many, w as usize), 0xFF00_0000);
            assert!(one == many);
        }
    }

    #[test]
    fn scaling_keeps_edges_in_place() {
        let mut p = plain(8, 2, [16, 128, 128]);
        p.planes[0].chunks_mut(8).for_each(|r| r[4..].fill(235));
        let out = drawn(&p, Rect::new(0, 0, 40, 10), Rect::new(0, 0, 40, 10));
        assert_eq!((out[0], out[17], out[22], out[39]), (0, 0, 0xFF_FFFF, 0xFF_FFFF));
        let out = drawn(&p, Rect::new(0, 0, 8, 2), Rect::new(0, 0, 40, 40));
        assert_eq!((out[3], out[4], out[8]), (0, 0xFF_FFFF, 0xFF_FFFF));
    }

    #[test]
    fn any_size_fits() {
        for (w, h) in [(1, 1), (2, 3), (33, 17), (300, 200)] {
            for (tw, th) in [(1, 1), (7, 40), (40, 3), (500, 400)] {
                drawn(&plain(w, h, [100, 1, 255]), Rect::new(-3, -2, tw, th), Rect::new(0, 0, 40, 40));
            }
        }
    }
}
