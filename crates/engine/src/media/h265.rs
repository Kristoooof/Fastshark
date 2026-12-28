//! H.265, where the machine has no part of its own for it.

use super::codec::{MAX_PIXELS, Picture, careful};
use super::hard::Machine;
use super::{Broken, Colors};
use rusty_h265::{Decoder, Error, Frame};

pub struct H265(Decoder);

impl Default for H265 {
    fn default() -> H265 {
        let mut d = Decoder::new();
        d.max_luma_samples = MAX_PIXELS as u64;
        H265(d)
    }
}

impl H265 {
    fn take(&mut self, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        loop {
            match self.0.next_frame() {
                Ok(f) => out.push((f.pts.unwrap_or(0), picture(&f)?)),
                Err(Error::Again) => return Ok(()),
                Err(_) => return Err(Broken),
            }
        }
    }
}

fn picture(f: &Frame) -> Result<Picture, Broken> {
    let p = &f.picture;
    let (x, y, w, h) = p.crop;
    if w * h == 0 || w * h > MAX_PIXELS {
        return Err(Broken);
    }
    let shared = match p.chroma_format_idc {
        0 | 1 => (1, 1),
        2 => (1, 0),
        _ => (0, 0),
    };
    let (cw, ch) = (w.div_ceil(1 << shared.0), h.div_ceil(1 << shared.1));
    let mut planes = [Vec::new(), Vec::new(), Vec::new()];
    let places = [(x, y, w, h), (x >> shared.0, y >> shared.1, cw, ch), (x >> shared.0, y >> shared.1, cw, ch)];
    for (i, (to, (x, y, w, h))) in planes.iter_mut().zip(places).enumerate() {
        if i > 0 && p.chroma_format_idc == 0 {
            to.resize(w * h, 128);
            continue;
        }
        let from = &p.planes[i];
        // The screen has eight bits.
        let more = u32::from(if i == 0 { p.bit_depth_luma } else { p.bit_depth_chroma }).clamp(8, 16) - 8;
        let half = if more == 0 { 0 } else { 1u32 << (more - 1) };
        to.reserve(w * h);
        for row in y..y + h {
            let line = from.data.get(row * from.stride + x..).and_then(|l| l.get(..w)).ok_or(Broken)?;
            to.extend(line.iter().map(|v| ((u32::from(*v) + half) >> more).min(255) as u8));
        }
    }
    Ok(Picture { width: w, height: h, planes, strides: [w, cw, cw], shared, colors: Colors::default() })
}

impl Machine for H265 {
    fn decode(&mut self, pts: i64, data: Vec<u8>, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        careful(|| {
            let fine = self.0.push_annexb(&data, Some(pts));
            self.take(out)?;
            fine.map_err(|_| Broken)
        })
    }

    fn finish(&mut self, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        careful(|| {
            self.0.flush();
            self.take(out)
        })
    }

    fn reset(&mut self) {
        *self = H265::default();
    }
}
