//! Films for the part of the machine that knows how to take them apart, without
//! the decoders of Windows, which are not there on every machine.
//!
//! What is here reads the heads of the pictures, keeps count of those that are
//! still needed, and writes down what the driver wants to know. It does not
//! touch the machine, so all of it can be tried everywhere; `os/dx.rs` hands it
//! over. The forms are those of the file `dxva.h` of Windows.

use crate::film::{self, Backend, Raw, Show};
use fastshark_engine::media::codec::{Picture, VideoDecoder};
use fastshark_engine::media::hard::Machine;
use fastshark_engine::media::{Codec, Sample, Track};

pub mod av1;
pub mod h265;
pub mod vp9;

/// One picture to take apart.
#[derive(Debug, Default)]
pub struct Job {
    /// The place it goes to.
    pub target: u8,
    /// Places of others that it is made from.
    pub from: Vec<u8>,
    /// Its head in the form of the driver.
    pub about: Vec<u8>,
    /// Weights for the parts of a picture, if the codec has any.
    pub weights: Option<Vec<u8>>,
    /// Where each part begins in `data`, in the form of the driver.
    pub parts: Vec<u8>,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub enum Step {
    /// Everything after it has another form.
    Form(Form),
    Decode(Box<Job>),
    /// The picture at a place is shown now: left, top, width and height of
    /// what is seen of it.
    Show {
        place: u8,
        pts: i64,
        seen: [u32; 4],
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Form {
    pub width: u32,
    pub height: u32,
    /// Pictures that are needed at the same time.
    pub places: u8,
    /// Ten bits instead of eight.
    pub is_deep: bool,
}

pub trait Front {
    /// What is to be done for a sample.
    fn feed(&mut self, pts: i64, sample: &[u8]) -> Result<Vec<Step>, String>;
    /// What is left at the end.
    fn finish(&mut self) -> Vec<Step> {
        Vec::new()
    }
    fn reset(&mut self);
}

/// Reads bits, the highest ones first.
pub struct Bits<'b> {
    data: &'b [u8],
    at: usize,
}

impl<'b> Bits<'b> {
    pub fn new(data: &'b [u8]) -> Bits<'b> {
        Bits { data, at: 0 }
    }

    pub fn bit(&mut self) -> Result<bool, String> {
        let b = self.data.get(self.at / 8).ok_or("csonka fejléc")?;
        let v = b >> (7 - self.at % 8) & 1;
        self.at += 1;
        Ok(v != 0)
    }

    pub fn n(&mut self, n: u32) -> Result<u32, String> {
        (0..n).try_fold(0, |v, _| Ok(v << 1 | u32::from(self.bit()?)))
    }

    /// A number with a sign, `n` bits with it.
    pub fn signed(&mut self, n: u32) -> Result<i32, String> {
        let v = self.n(n)? as i32;
        Ok(v << (32 - n) >> (32 - n))
    }

    /// One of the numbers below `n`, the small ones with a bit less.
    pub fn below(&mut self, n: u32) -> Result<u32, String> {
        let bits = 32 - n.leading_zeros();
        let short = (1 << bits) - n;
        let v = self.n(bits - 1)?;
        Ok(if v < short { v } else { (v << 1) - short + u32::from(self.bit()?) })
    }

    /// Exp-Golomb.
    pub fn ue(&mut self) -> Result<u32, String> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return Err("hibás fejléc".into());
            }
        }
        Ok((1 << zeros) - 1 + self.n(zeros)?)
    }

    /// Bits so far.
    pub fn place(&self) -> usize {
        self.at
    }

    pub fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }
}

/// Writes numbers one after the other, the lowest byte first.
#[derive(Default)]
pub struct Form8(pub Vec<u8>);

impl Form8 {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn i8(&mut self, v: i32) -> &mut Self {
        self.u8(v.clamp(-128, 127) as i8 as u8)
    }
    pub fn u16(&mut self, v: u32) -> &mut Self {
        self.0.extend((v as u16).to_le_bytes());
        self
    }
    pub fn i16(&mut self, v: i32) -> &mut Self {
        self.0.extend((v as i16).to_le_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend(v.to_le_bytes());
        self
    }
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.u32(v as u32)
    }
    pub fn all(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
}

/// Puts flags and small numbers into one, the first one lowest: `(value,
/// bits)`.
pub fn pack(parts: &[(u32, u32)]) -> u32 {
    let (all, _) = parts.iter().fold((0, 0), |(all, at), (v, n)| (all | (v & ((1 << n) - 1)) << at, at + n));
    all
}

/// Who reads the heads of a codec.
pub fn front(kind: Codec) -> Option<Box<dyn Front>> {
    Some(match kind {
        Codec::Vp9 => Box::new(vp9::Vp9::default()),
        Codec::H265 => Box::new(h265::H265::default()),
        Codec::Av1 => Box::new(av1::Av1::default()),
        _ => return None,
    })
}

/// Short films to try the machine with.
pub fn clip(kind: Codec, is_deep: bool) -> Option<&'static [u8]> {
    Some(match (kind, is_deep) {
        (Codec::Vp9, false) => include_bytes!("clips/vp9.bin"),
        (Codec::Vp9, true) => include_bytes!("clips/vp9-10.bin"),
        (Codec::H265, false) => include_bytes!("clips/h265.bin"),
        (Codec::H265, true) => include_bytes!("clips/h265-10.bin"),
        (Codec::Av1, false) => include_bytes!("clips/av1.bin"),
        (Codec::Av1, true) => include_bytes!("clips/av1-10.bin"),
        _ => return None,
    })
}

/// Hands on what is seen of a picture with the colours by turns. `rows`: of the
/// whole, before the colours begin.
pub fn give(all: &[u8], stride: usize, rows: usize, seen: [u32; 4], wide: bool, pts: i64, show: &mut Show) -> bool {
    let [left, top, ..] = seen.map(|v| v as usize);
    let one = if wide { 2 } else { 1 };
    // Colours are shared by two pixels in each direction.
    let (left, top) = (left & !1, top & !1);
    let Some((bright, colors)) = all.split_at_checked(stride * rows) else { return false };
    let bright = bright.get(top * stride + left * one..);
    let colors = colors.get(top / 2 * stride + left * one..);
    let (Some(bright), Some(colors)) = (bright, colors) else { return false };
    show(pts, seen[2], seen[3], Raw::Pairs { bright, colors, stride, wide })
}

/// The pictures of a clip as our own decoder sees them.
fn own(kind: Codec, clip: &[u8]) -> Option<Vec<(i64, Picture)>> {
    let mut out = Vec::new();
    if kind == Codec::H265 {
        let mut d = fastshark_engine::media::h265::H265::default();
        for (pts, s) in samples(clip) {
            d.decode(pts, s.to_vec(), &mut out).ok()?;
        }
        d.finish(&mut out).ok()?;
        return Some(out);
    }
    let (setup, colors, size) = Default::default();
    let mut d = VideoDecoder::new(&Track { id: 0, codec: kind, setup, size, shown: size, colors }).ok()?;
    for (pts, s) in samples(clip) {
        let s = Sample { track: 0, dts: pts, pts, duration: 0, key: pts == 0, data: s.to_vec().into(), lock: None };
        out.extend(d.decode(&s).ok()?.map(|p| (pts, p)));
    }
    Some(out)
}

/// Whether somebody makes the same of a clip as our own decoder does.
pub fn compare(kind: Codec, clip: &[u8], b: &mut dyn Backend) -> Result<(), String> {
    let wanted = own(kind, clip).ok_or("a próbafilm hibás")?;
    let (mut seen, mut wrong) = (0, None);
    let mut memory = None;
    let mut show = |pts, w: u32, h: u32, raw: Raw| {
        let i = seen;
        seen += 1;
        let Some((at, p)) = wanted.get(i) else { return true };
        if (*at, p.width, p.height) != (pts, w as usize, h as usize) {
            wrong.get_or_insert(format!("{i}. kép: {w}x{h}, {pts} a {}x{}, {at} helyett", p.width, p.height));
            return true;
        }
        let (y, c) = film::parts(w, h);
        let m = memory.get_or_insert_with(|| crate::os::Memory::both(y + 2 * c));
        let Some(m) = m else { return false };
        if film::write_down(m, 0, w, h, &raw).is_none() {
            wrong.get_or_insert("csonka kép".into());
            return true;
        }
        let (mut is, mut from) = (Vec::new(), 0);
        m.read_bytes(0, &mut is, y + 2 * c);
        for (plane, n) in p.planes.iter().zip([y, c, c]) {
            // Shortening ten bits to eight may be done in two ways.
            let bad = is[from..from + n].iter().zip(plane.iter()).filter(|(a, b)| a.abs_diff(**b) > 1).count();
            if bad > 0 || plane.len() != n {
                wrong.get_or_insert(format!("{i}. kép: {bad} hibás képpont a {n}-ből"));
            }
            from += n;
        }
        true
    };
    for (pts, s) in samples(clip) {
        b.push(pts, s, &mut show)?;
    }
    b.drain(&mut show)?;
    match wrong {
        Some(w) => Err(format!("a próbafilm képei mások; {w}")),
        None if seen != wanted.len() => Err(format!("a próbafilm {} képéből {seen} jött ki", wanted.len())),
        None => Ok(()),
    }
}

/// Each sample of a clip has its length and its time before it.
pub fn samples(clip: &[u8]) -> Vec<(i64, &[u8])> {
    let mut rest = clip;
    let mut out = Vec::new();
    while let Some((head, tail)) = rest.split_first_chunk::<8>() {
        let [a, b, c, d, t @ ..] = *head;
        let n = u32::from_le_bytes([a, b, c, d]) as usize;
        let Some((data, tail)) = tail.split_at_checked(n) else { break };
        out.push((i64::from(u32::from_le_bytes(t)), data));
        rest = tail;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [(Codec, bool); 6] = [
        (Codec::Vp9, false),
        (Codec::Vp9, true),
        (Codec::H265, false),
        (Codec::H265, true),
        (Codec::Av1, false),
        (Codec::Av1, true),
    ];

    /// Bytes of a head and of a part, as the drivers count them.
    fn sizes(kind: Codec) -> (usize, usize) {
        match kind {
            Codec::Vp9 => (208, 10),
            Codec::H265 => (232, 10),
            _ => (912, 16),
        }
    }

    /// What the machine is measured against.
    #[test]
    fn clips_are_whole() {
        for (kind, is_deep) in KINDS {
            let clip = clip(kind, is_deep).expect("clip");
            let all = own(kind, clip).expect("pictures");
            assert_eq!(all.len(), samples(clip).len(), "{kind:?}");
            assert!(all.iter().all(|p| (p.1.width, p.1.height) == (256, 144)));
        }
    }

    #[test]
    fn films_are_taken_apart() {
        for (kind, is_deep) in KINDS {
            check(kind, &samples(clip(kind, is_deep).expect("clip")));
        }
        if let Ok(more) = std::env::var("FASTSHARK_CLIPS") {
            for f in more.split(',') {
                let clip = std::fs::read(f).expect("clip");
                let is = |n: &str| f.rsplit('/').next().is_some_and(|f| f.starts_with(n));
                let kind = if is("vp9") { Codec::Vp9 } else { Codec::Av1 };
                check(if is("h265") { Codec::H265 } else { kind }, &samples(&clip));
            }
        }
    }

    fn check(kind: Codec, samples: &[(i64, &[u8])]) {
        let mut f = front(kind).expect("front");
        let (size, part) = sizes(kind);
        let (mut form, mut full, mut shown) = (Form::default(), [false; 32], Vec::new());
        let mut steps = Vec::new();
        for (pts, s) in samples {
            steps.extend(f.feed(*pts, s).unwrap_or_else(|e| panic!("{kind:?}, {pts}: {e}")));
        }
        steps.extend(f.finish());
        for s in steps {
            match s {
                Step::Form(new) => (form, full) = (new, [false; 32]),
                Step::Decode(j) => {
                    assert_eq!(j.about.len(), size, "{kind:?}");
                    assert!(j.target < form.places && !j.parts.is_empty() && j.parts.len() % part == 0);
                    assert!(j.from.iter().all(|p| full[usize::from(*p)] && *p != j.target), "{kind:?}");
                    full[usize::from(j.target)] = true;
                }
                Step::Show { place, pts, seen } => {
                    assert!(full[usize::from(place)]);
                    assert!(seen[0] + seen[2] <= form.width && seen[1] + seen[3] <= form.height);
                    shown.push(pts);
                }
            }
        }
        assert!(shown.is_sorted(), "{kind:?}: {shown:?}");
        let mut all: Vec<_> = samples.iter().map(|s| s.0).collect();
        all.sort_unstable();
        assert_eq!(shown, all, "{kind:?}");
    }

    /// Broken films may be refused, but nothing worse.
    #[test]
    fn hostile_films_are_harmless() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        for (kind, is_deep) in KINDS {
            let clip = clip(kind, is_deep).expect("clip");
            for _ in 0..300 {
                let mut f = front(kind).expect("front");
                for (pts, s) in samples(clip) {
                    let mut s = s.to_vec();
                    if next() % 3 == 0 {
                        let at = next() % s.len().min(60);
                        s[at] = next() as u8;
                    }
                    if next() % 40 == 0 {
                        s.truncate(next() % s.len());
                    }
                    let _ = f.feed(pts, &s);
                }
                f.finish();
            }
        }
    }
}
