//! Pixel operations on layers: blurring, colour filters and clipping. Layers
//! hold premultiplied 0xAARRGGBB.

use crate::css::effects::Filter;
use crate::image::Bitmap;

/// Three box blurs in a row are visually the same as a Gaussian blur.
pub fn blur_channel(data: &mut Vec<u8>, w: usize, h: usize, sigma: f32) {
    let size = ((sigma * 1.88 + 0.5).floor() as usize).max(1);
    if size < 2 || w == 0 || h == 0 {
        return;
    }
    let mut other = vec![0u8; data.len()];
    // Boxes of an even size sit half a pixel off, in turns to either side.
    let boxes = if size % 2 == 0 { [(size, 0), (size, 1), (size + 1, 0)] } else { [(size, 0); 3] };
    for (size, shift) in boxes {
        // Each pass also transposes, so rows are always the fast direction.
        box_pass(data, &mut other, w, h, size, shift);
        box_pass(&other, data, h, w, size, shift);
    }
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, size: usize, shift: usize) {
    let left = size / 2 - shift;
    let right = size - left;
    let scale = (1u32 << 16) / size as u32;
    for (y, row) in src.chunks_exact(w).enumerate().take(h) {
        let mut sum: u32 = row.iter().take(right).map(|v| *v as u32).sum();
        for x in 0..w {
            dst[x * h + y] = ((sum * scale + (1 << 15)) >> 16).min(255) as u8;
            if x + right < w {
                sum += row[x + right] as u32;
            }
            if x >= left {
                sum -= row[x - left] as u32;
            }
        }
    }
}

pub fn blur(b: &mut Bitmap, sigma: f32) {
    let (w, h) = (b.width as usize, b.height as usize);
    for shift in [0, 8, 16, 24] {
        let mut channel: Vec<u8> = b.pixels.iter().map(|p| (p >> shift) as u8).collect();
        blur_channel(&mut channel, w, h, sigma);
        for (p, c) in b.pixels.iter_mut().zip(channel) {
            *p = *p & !(255 << shift) | (c as u32) << shift;
        }
    }
}

/// Applies a colour filter; `Blur` and `DropShadow` are handled by the caller.
pub fn recolor(b: &mut Bitmap, f: &Filter) {
    // Luminance weights used by the filter specification.
    const L: [f32; 3] = [0.2126, 0.7152, 0.0722];
    let saturate =
        |s: f32| std::array::from_fn(|i| std::array::from_fn(|j| L[j] * (1.0 - s) + if i == j { s } else { 0.0 }));
    let mut offset = 0.0;
    let scaled = |k: f32| std::array::from_fn(|i| std::array::from_fn(|j| if i == j { k } else { 0.0 }));
    let m: [[f32; 3]; 3] = match f {
        Filter::Brightness(v) => scaled(*v),
        Filter::Contrast(v) => {
            offset = (1.0 - v) / 2.0;
            scaled(*v)
        }
        Filter::Invert(v) => {
            offset = *v;
            scaled(1.0 - 2.0 * v)
        }
        Filter::Saturate(v) => saturate(*v),
        Filter::Grayscale(v) => saturate(1.0 - v),
        Filter::Sepia(v) => {
            const S: [[f32; 3]; 3] = [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]];
            std::array::from_fn(|i| std::array::from_fn(|j| S[i][j] * v + if i == j { 1.0 - v } else { 0.0 }))
        }
        Filter::HueRotate(deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            [
                [0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928],
                [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283],
                [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072],
            ]
        }
        Filter::Opacity(v) => {
            b.pixels.iter_mut().for_each(|p| *p = scale_alpha(*p, (v * 255.0) as u32));
            return;
        }
        Filter::Blur(_) | Filter::DropShadow(_) => return,
    };
    for p in b.pixels.iter_mut().filter(|p| **p >> 24 != 0) {
        let a = (*p >> 24) as f32;
        let c: [f32; 3] = [16, 8, 0].map(|s| (*p >> s & 255) as f32);
        let ch = |i: usize| (m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2] + offset * a + 0.5).clamp(0.0, a) as u32;
        *p = *p & 0xFF00_0000 | ch(0) << 16 | ch(1) << 8 | ch(2);
    }
}

/// Premultiplied pixel times `k`/255.
pub fn scale_alpha(p: u32, k: u32) -> u32 {
    if k >= 255 {
        return p;
    }
    let rb = ((p & 0x00FF_00FF) * k + 0x0080_0080) >> 8 & 0x00FF_00FF;
    let ag = ((p >> 8 & 0x00FF_00FF) * k + 0x0080_0080) & 0xFF00_FF00;
    rb | ag
}

/// Keeps the inside of a polygon, with soft edges.
pub fn clip_polygon(b: &mut Bitmap, points: &[(f32, f32)]) {
    const SUB: usize = 4;
    let w = b.width as usize;
    let mut cover = vec![0f32; w];
    for y in 0..b.height as usize {
        cover.fill(0.0);
        for s in 0..SUB {
            let sy = y as f32 + (s as f32 + 0.5) / SUB as f32;
            // Crossings with the winding direction of the edge.
            let mut xs: Vec<(f32, i32)> = Vec::new();
            for (i, a) in points.iter().enumerate() {
                let c = points[(i + 1) % points.len()];
                if (a.1 <= sy) != (c.1 <= sy) {
                    let x = a.0 + (sy - a.1) / (c.1 - a.1) * (c.0 - a.0);
                    xs.push((x, if c.1 > a.1 { 1 } else { -1 }));
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for p in xs.windows(2) {
                winding += p[0].1;
                if winding != 0 {
                    let (x0, x1) = (p[0].0.clamp(0.0, w as f32), p[1].0.clamp(0.0, w as f32));
                    for (x, c) in cover.iter_mut().enumerate().take(x1.ceil() as usize).skip(x0 as usize) {
                        *c += ((x1.min(x as f32 + 1.0) - x0.max(x as f32)) / SUB as f32).max(0.0);
                    }
                }
            }
        }
        for (p, c) in b.pixels[y * w..][..w].iter_mut().zip(&cover) {
            *p = scale_alpha(*p, (c * 255.0 + 0.5) as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_the_total() {
        let mut d = vec![0u8; 101 * 101];
        d[50 * 101 + 50] = 255;
        d[50 * 101 + 51] = 255;
        d[51 * 101 + 50] = 255;
        d[51 * 101 + 51] = 255;
        let mut flat = vec![200u8; 101 * 101];
        blur_channel(&mut d, 101, 101, 1.5);
        blur_channel(&mut flat, 101, 101, 4.0);
        assert!(d[50 * 101 + 50] < 255 && d[45 * 101 + 50] < 5 && d[50 * 101 + 53] > 0);
        assert!((195..=201).contains(&flat[50 * 101 + 50]), "{}", flat[50 * 101 + 50]);
    }

    #[test]
    fn colour_filters() {
        let one = |p: u32, f: Filter| {
            let mut b = Bitmap { width: 1, height: 1, pixels: vec![p], opaque: false };
            recolor(&mut b, &f);
            b.pixels[0]
        };
        assert_eq!(one(0xFF00_0000, Filter::Invert(1.0)), 0xFFFF_FFFF);
        assert_eq!(one(0x8080_0000, Filter::Brightness(0.0)), 0x8000_0000);
        assert_eq!(one(0xFF10_2030, Filter::Saturate(1.0)), 0xFF10_2030);
        assert_eq!(scale_alpha(0xFF80_4020, 128) >> 24, 0x80);
    }

    #[test]
    fn polygons() {
        let mut b = Bitmap { width: 4, height: 4, pixels: vec![0xFFFF_FFFF; 16], opaque: false };
        clip_polygon(&mut b, &[(1.0, 1.0), (3.0, 1.0), (3.0, 3.0), (1.0, 3.0)]);
        assert_eq!(b.pixels.iter().filter(|p| **p == 0xFFFF_FFFF).count(), 4);
        assert_eq!(b.pixels.iter().filter(|p| **p == 0).count(), 12);
    }
}
