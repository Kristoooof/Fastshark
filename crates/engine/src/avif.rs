//! Pictures of pages as AVIF files, for tabs that are frozen. Only what this
//! program has written itself is ever read.

use ravif::{BitDepth, Encoder, Img, RGB8};
use rusty_av1d::{Decoder, PixelLayout, PlanarImageComponent, Settings};

/// Out of 100. A page can still be recognized, and that is all it is for.
const QUALITY: f32 = 10.0;
/// Out of 10.
const SPEED: u8 = 10;
const MAX: u32 = 16_384;

/// `pixels` are `0xRRGGBB`.
pub fn pack(width: u32, height: u32, pixels: &[u32]) -> Option<Vec<u8>> {
    let count = width as usize * height as usize;
    if count == 0 || width > MAX || height > MAX {
        return None;
    }
    let rgb: Vec<RGB8> =
        pixels.get(..count)?.iter().map(|p| RGB8::new((p >> 16) as u8, (p >> 8) as u8, *p as u8)).collect();
    let encoder = Encoder::new()
        .with_quality(QUALITY)
        .with_speed(SPEED)
        .with_bit_depth(BitDepth::Eight)
        .with_num_threads(Some(1));
    Some(encoder.encode_rgb(Img::new(&rgb, width as usize, height as usize)).ok()?.avif_file)
}

/// The only picture of a file by `pack`: what its `mdat` box holds.
fn film(mut file: &[u8]) -> Option<&[u8]> {
    loop {
        let (size, rest) = file.split_first_chunk::<4>()?;
        let size = u32::from_be_bytes(*size) as usize;
        if rest.starts_with(b"mdat") {
            return file.get(8..size).filter(|d| !d.is_empty());
        }
        file = file.get(size.max(8)..)?;
    }
}

/// Width, height and `0xRRGGBB`.
pub fn unpack(file: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    // The decoder gives up like this when a file is damaged.
    std::panic::catch_unwind(|| decode(file)).ok().flatten()
}

fn decode(file: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    let mut settings = Settings::new();
    settings.set_n_threads(1);
    settings.set_frame_size_limit(MAX * MAX / 4);
    let mut d = Decoder::with_settings(&settings).ok()?;
    // It says so if it wants to be asked for the picture first.
    let _ = d.send_data(film(file)?.into(), None, None, None);
    let p = d.get_picture().ok()?;
    if p.bit_depth() != 8 || p.pixel_layout() != PixelLayout::I444 {
        return None;
    }
    let (w, h) = (p.width() as usize, p.height() as usize);
    let all = [PlanarImageComponent::Y, PlanarImageComponent::U, PlanarImageComponent::V];
    let planes = all.map(|c| (p.plane(c), p.stride(c) as usize));
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = |i: usize| planes[i].0.get(y * planes[i].1..)?.get(..w);
        let (a, b, c) = (row(0)?, row(1)?, row(2)?);
        for ((y, u), v) in a.iter().zip(b).zip(c) {
            // BT.601 with the full range, which is what `pack` writes.
            let (y, u, v) = (f32::from(*y), f32::from(*u) - 128.0, f32::from(*v) - 128.0);
            let part = |v: f32| v.round().clamp(0.0, 255.0) as u32;
            out.push(part(y + 1.402 * v) << 16 | part(y - 0.344_14 * u - 0.714_14 * v) << 8 | part(y + 1.772 * u));
        }
    }
    Some((w as u32, h as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let (w, h) = (331, 97);
        let at = |x: u32, y: u32| {
            if x < 160 {
                0x20_60C0
            } else if y < 50 {
                0xF0_F0F0
            } else {
                0x10_9030
            }
        };
        let pixels: Vec<u32> = (0..h).flat_map(|y| (0..w).map(move |x| at(x, y))).collect();
        let file = pack(w, h, &pixels).expect("packed");
        assert!(file.len() < 3000, "{}", file.len());
        let (w2, h2, back) = unpack(&file).expect("unpacked");
        assert_eq!((w, h), (w2, h2));
        for (x, y) in [(20, 20), (100, 80), (300, 10), (300, 90)] {
            let (a, b) = (at(x, y), back[(y * w + x) as usize]);
            for sh in [0, 8, 16] {
                assert!(((a >> sh & 255) as i32 - (b >> sh & 255) as i32).abs() < 12, "{a:06x} {b:06x}");
            }
        }
    }

    #[test]
    fn damaged() {
        let file = pack(64, 64, &[0x12_3456; 64 * 64]).expect("packed");
        assert!(unpack(&[]).is_none());
        for i in 0..file.len() {
            assert!(unpack(&file[..i]).is_none_or(|p| p.2.len() == (p.0 * p.1) as usize));
            let mut bad = file.clone();
            bad[i] ^= 0x55;
            let _ = unpack(&bad);
        }
    }
}
