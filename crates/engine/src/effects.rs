//! Pixel operations on layers: blurring, colour filters and clipping. Layers
//! hold premultiplied 0xAARRGGBB.

use crate::css::effects::Filter;
use crate::css::property::Blend;
use crate::image::Bitmap;

/// Blurs a picture with one byte per pixel.
pub fn blur_channel(data: &mut [u8], w: usize, h: usize, sigma: f32) {
    blur_all(data.as_chunks_mut::<1>().0, w, h, sigma);
}

pub fn blur(b: &mut Bitmap, sigma: f32) {
    let mut data: Vec<[u8; 4]> = b.pixels.iter().map(|p| p.to_le_bytes()).collect();
    blur_all(&mut data, b.width as usize, b.height as usize, sigma);
    b.pixels.iter_mut().zip(data).for_each(|(p, d)| *p = u32::from_le_bytes(d));
}

/// Three box blurs in a row are visually the same as a Gaussian blur.
fn blur_all<const N: usize>(data: &mut [[u8; N]], w: usize, h: usize, sigma: f32) {
    let size = ((sigma * 1.88 + 0.5).floor() as usize).max(1);
    if size < 2 || w == 0 || h == 0 {
        return;
    }
    // A strongly blurred picture has no detail, so a small copy is enough.
    let shrink = (sigma / 3.0) as usize;
    if shrink >= 2 {
        let (sw, sh) = (w.div_ceil(shrink), h.div_ceil(shrink));
        let mut small = vec![[0; N]; sw * sh];
        let mut sums = vec![[0u32; N]; sw];
        for (row, cells) in small.chunks_exact_mut(sw).zip(data.chunks(w * shrink)) {
            sums.fill([0; N]);
            for line in cells.chunks_exact(w) {
                for (sum, cell) in sums.iter_mut().zip(line.chunks(shrink)) {
                    cell.iter().for_each(|p| (0..N).for_each(|i| sum[i] += p[i] as u32));
                }
            }
            // Cells cut off at the edge continue with nothing.
            let count = (shrink * shrink) as u32;
            row.iter_mut().zip(&sums).for_each(|(out, sum)| *out = sum.map(|v| (v / count) as u8));
        }
        blur_all(&mut small, sw, sh, sigma / shrink as f32);
        enlarge(&small, (sw, sh), data, w, |i| {
            let p = ((2 * i + 1) * 128 / shrink).saturating_sub(128);
            (p / 256, (p % 256) as u32)
        });
        return;
    }
    let mut other = vec![[0; N]; data.len()];
    // Rows go past each other much faster than columns, so the picture is
    // turned for the second half.
    let pass = |data: &mut [[u8; N]], other: &mut [[u8; N]], w: usize, h: usize| {
        // Boxes of an even size sit half a pixel off, in turns to either side.
        let boxes = if size.is_multiple_of(2) { [(size, 0), (size, 1), (size + 1, 0)] } else { [(size, 0); 3] };
        box_pass(data.as_flattened(), other.as_flattened_mut(), w * N, h, boxes[0]);
        box_pass(other.as_flattened(), data.as_flattened_mut(), w * N, h, boxes[1]);
        box_pass(data.as_flattened(), other.as_flattened_mut(), w * N, h, boxes[2]);
        turn(other, data, w, h);
    };
    pass(data, &mut other, w, h);
    pass(data, &mut other, h, w);
}

/// Every pixel becomes the mean of those above and below of it.
fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, (size, shift): (usize, usize)) {
    let left = size / 2 - shift;
    let right = size - left;
    let (scale, half) = ((1u32 << 16) / size as u32, size as u16 / 2);
    let mut sums = vec![half; w];
    let line = |y: usize| &src[y * w..][..w];
    for y in 0..right.min(h) {
        sums.iter_mut().zip(line(y)).for_each(|(s, v)| *s += *v as u16);
    }
    for (y, row) in dst.chunks_exact_mut(w).enumerate().take(h) {
        row.iter_mut().zip(&sums).for_each(|(d, s)| *d = ((*s as u32 * scale) >> 16) as u8);
        if y + right < h {
            sums.iter_mut().zip(line(y + right)).for_each(|(s, v)| *s += *v as u16);
        }
        if y >= left {
            sums.iter_mut().zip(line(y - left)).for_each(|(s, v)| *s -= *v as u16);
        }
    }
}

/// Rows become columns.
fn turn<const N: usize>(src: &[[u8; N]], dst: &mut [[u8; N]], w: usize, h: usize) {
    const BLOCK: usize = 16;
    for y0 in (0..h).step_by(BLOCK) {
        for x0 in (0..w).step_by(BLOCK) {
            for y in y0..(y0 + BLOCK).min(h) {
                let row = &src[y * w..][..w];
                (x0..(x0 + BLOCK).min(w)).for_each(|x| dst[x * h + y] = row[x]);
            }
        }
    }
}

/// Fills `to`, `w` pixels wide, from a smaller picture. `place` tells the pixel
/// there for a row or column, and how much of the next one, in 1/256.
pub fn enlarge<const N: usize>(
    small: &[[u8; N]],
    (sw, sh): (usize, usize),
    to: &mut [[u8; N]],
    w: usize,
    place: impl Fn(usize) -> (usize, u32),
) {
    let step = |i: usize, n: usize| {
        let (a, part) = place(i);
        (a.min(n - 1), (a + 1).min(n - 1), part)
    };
    let columns: Vec<_> = (0..w).map(|x| step(x, sw)).collect();
    let mut line = vec![[0u16; N]; sw];
    for (y, row) in to.chunks_exact_mut(w).enumerate() {
        let (y0, y1, part) = step(y, sh);
        let (top, bottom) = (small[y0 * sw..][..sw].as_flattened(), small[y1 * sw..][..sw].as_flattened());
        for (v, (a, b)) in line.as_flattened_mut().iter_mut().zip(top.iter().zip(bottom)) {
            *v = *a as u16 * (256 - part) as u16 + *b as u16 * part as u16;
        }
        for (p, (x0, x1, part)) in row.iter_mut().zip(&columns) {
            let (a, b) = (&line[*x0], &line[*x1]);
            *p = std::array::from_fn(|i| ((a[i] as u32 * (256 - part) + b[i] as u32 * part + (1 << 15)) >> 16) as u8);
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
        let c = [(*p >> 16 & 255) as f32, (*p >> 8 & 255) as f32, (*p & 255) as f32];
        let ch = |i: usize| (m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2] + offset * a + 0.5).clamp(0.0, a) as u32;
        *p = *p & 0xFF00_0000 | ch(0) << 16 | ch(1) << 8 | ch(2);
    }
}

/// Mixes a premultiplied pixel with the one below, both from 0 to 1.
#[inline(always)]
pub fn mix(below: [f32; 4], above: [f32; 4], how: Blend) -> [f32; 4] {
    // `map` of arrays is not put in place by the compiler, which counts here.
    #[inline(always)]
    fn each(c: [f32; 3], f: impl Fn(f32) -> f32) -> [f32; 3] {
        [f(c[0]), f(c[1]), f(c[2])]
    }
    let ([br, bg, bb, ba], [sr, sg, sb, sa]) = (below, above);
    if how == Blend::Plus {
        return std::array::from_fn(|i| (below[i] + above[i]).min(1.0));
    }
    let plain = |c: f32, a: f32| if a > 0.0 { c / a } else { 0.0 };
    let (b, s) = ([plain(br, ba), plain(bg, ba), plain(bb, ba)], [plain(sr, sa), plain(sg, sa), plain(sb, sa)]);
    let light = |c: [f32; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let most = |c: [f32; 3]| c[0].max(c[1]).max(c[2]);
    let least = |c: [f32; 3]| c[0].min(c[1]).min(c[2]);
    let lit = |c: [f32; 3], l: f32| {
        let d = l - light(c);
        let c = [c[0] + d, c[1] + d, c[2] + d];
        let (l, n, x) = (light(c), least(c), most(c));
        let c = if n < 0.0 { each(c, |v| l + (v - l) * l / (l - n)) } else { c };
        if x > 1.0 { each(c, |v| l + (v - l) * (1.0 - l) / (x - l)) } else { c }
    };
    let rich = |c: [f32; 3], s: f32| {
        let (n, x) = (least(c), most(c));
        if x > n { each(c, |v| (v - n) * s / (x - n)) } else { [0.0; 3] }
    };
    let hard = |b: f32, s: f32| if s <= 0.5 { 2.0 * b * s } else { b + 2.0 * s - 1.0 - b * (2.0 * s - 1.0) };
    let one = |b: f32, s: f32| match how {
        Blend::Multiply => b * s,
        Blend::Screen => b + s - b * s,
        Blend::Overlay => hard(s, b),
        Blend::Darken => b.min(s),
        Blend::Lighten => b.max(s),
        Blend::Dodge if b == 0.0 => 0.0,
        Blend::Dodge if s >= 1.0 => 1.0,
        Blend::Dodge => (b / (1.0 - s)).min(1.0),
        Blend::Burn if b >= 1.0 => 1.0,
        Blend::Burn if s <= 0.0 => 0.0,
        Blend::Burn => 1.0 - ((1.0 - b) / s).min(1.0),
        Blend::Hard => hard(b, s),
        Blend::Soft if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
        Blend::Soft => {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            b + (2.0 * s - 1.0) * (d - b)
        }
        Blend::Difference => (b - s).abs(),
        Blend::Exclusion => b + s - 2.0 * b * s,
        _ => s,
    };
    let mixed = match how {
        Blend::Hue => lit(rich(s, most(b) - least(b)), light(b)),
        Blend::Saturation => lit(rich(b, most(s) - least(s)), light(b)),
        Blend::Color => lit(s, light(b)),
        Blend::Luminosity => lit(b, light(s)),
        _ => [one(b[0], s[0]), one(b[1], s[1]), one(b[2], s[2])],
    };
    let c = |i: usize| above[i] * (1.0 - ba) + below[i] * (1.0 - sa) + sa * ba * mixed[i];
    [c(0), c(1), c(2), sa + ba - sa * ba]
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

type Place = (f32, f32);

/// Keeps what lies in some closed lines, with soft edges. `odd`: what is
/// surrounded twice lies outside.
pub fn clip_polygon(b: &mut Bitmap, lines: &[Vec<Place>], odd: bool) {
    const SUB: usize = 4;
    let w = b.width as usize;
    let mut cover = vec![0f32; w];
    // The ends of each piece, the upper one first, and which way it goes.
    let mut edges: Vec<(Place, Place, i32)> = Vec::new();
    for l in lines.iter().filter(|l| l.len() > 1) {
        for (i, a) in l.iter().enumerate() {
            let c = l[(i + 1) % l.len()];
            if a.1 != c.1 {
                edges.push(if a.1 < c.1 { (*a, c, 1) } else { (c, *a, -1) });
            }
        }
    }
    edges.sort_by(|a, b| a.0.1.total_cmp(&b.0.1));
    let mut xs: Vec<(f32, i32)> = Vec::new();
    for y in 0..b.height as usize {
        cover.fill(0.0);
        let below = edges.partition_point(|e| e.0.1 <= y as f32 + 1.0);
        for s in 0..SUB {
            let sy = y as f32 + (s as f32 + 0.5) / SUB as f32;
            xs.clear();
            let here = edges[..below].iter().filter(|e| e.0.1 <= sy && e.1.1 > sy);
            xs.extend(here.map(|(a, c, way)| (a.0 + (sy - a.1) / (c.1 - a.1) * (c.0 - a.0), *way)));
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for p in xs.windows(2) {
                winding += p[0].1;
                if if odd { winding % 2 != 0 } else { winding != 0 } {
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
        // A sharp edge, against the exact Gaussian: just below and just above
        // the strength where the shortcut for strong blurs starts.
        for (sigma, exact) in [(5.9, [227, 112, 9]), (6.1, [226, 112, 10])] {
            let mut d: Vec<u8> = (0..200 * 200).map(|i| if i % 200 < 100 { 240 } else { 0 }).collect();
            blur_channel(&mut d, 200, 200, sigma);
            let got = [90, 100, 110].map(|x| d[100 * 200 + x] as i32);
            assert!(got.iter().zip(exact).all(|(a, b): (&i32, i32)| (a - b).abs() <= 4), "{got:?} {exact:?}");
        }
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
        let square = |a: f32, b: f32| vec![(a, a), (b, a), (b, b), (a, b)];
        let left = |lines: &[Vec<(f32, f32)>], odd| {
            let mut b = Bitmap { width: 6, height: 6, pixels: vec![0xFFFF_FFFF; 36], opaque: false };
            clip_polygon(&mut b, lines, odd);
            let count = |v| b.pixels.iter().filter(|p| **p == v).count();
            (count(0xFFFF_FFFF), count(0))
        };
        assert_eq!(left(&[square(1.0, 3.0)], false), (4, 32));
        assert_eq!(left(&[square(1.0, 5.0), square(2.0, 4.0)], false), (16, 20));
        assert_eq!(left(&[square(1.0, 5.0), square(2.0, 4.0)], true), (12, 24));
        assert_eq!(left(&[], true), (0, 36));
    }
}
