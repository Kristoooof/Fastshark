//! The decoders, all of them written in Rust. Files are hostile: whatever a
//! decoder does with one, only that film stops.

use super::{Broken, Codec, Colors, Sample, Track};
use rusty_h264_common::YuvFrame;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Larger pictures are refused.
const MAX_PIXELS: usize = 4096 * 2304;

/// One picture of a film: brightness and two colour differences, each with
/// eight bits.
#[derive(Debug, Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub planes: [Vec<u8>; 3],
    /// Bytes from one row to the next.
    pub strides: [usize; 3],
    /// How many pixels share a colour, as a power of two in each direction.
    pub shared: (u32, u32),
    pub colors: Colors,
}

fn careful<T>(f: impl FnOnce() -> Result<T, Broken>) -> Result<T, Broken> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(Err(Broken))
}

enum Pictures {
    H264 {
        decoder: Box<rusty_h264_decoder::Decoder>,
        /// Settings that some files only have at the beginning.
        head: Vec<u8>,
        /// Bytes that say how long each part of a sample is.
        prefix: usize,
        /// A sample with the marks the decoder looks for.
        text: Vec<u8>,
        fresh: bool,
    },
    Vp9(Box<rusty_vp9::Vp9Decoder>),
}

pub struct VideoDecoder {
    inner: Pictures,
    colors: Colors,
}

const MARK: [u8; 4] = [0, 0, 0, 1];

/// Settings and the length of prefixes from an `avcC` box.
fn h264_setup(b: &[u8]) -> Result<(Vec<u8>, usize), Broken> {
    if b.is_empty() {
        return Ok((Vec::new(), 4));
    }
    let prefix = usize::from(b.get(4).ok_or(Broken)? & 3) + 1;
    let mut out = Vec::new();
    let mut at = 5;
    for mask in [31, 255] {
        let count = b.get(at).ok_or(Broken)? & mask;
        at += 1;
        for _ in 0..count {
            let n = b.get(at..at + 2).and_then(|b| b.first_chunk()).ok_or(Broken)?;
            let n = usize::from(u16::from_be_bytes(*n));
            out.extend(MARK);
            out.extend(b.get(at + 2..at + 2 + n).ok_or(Broken)?);
            at += 2 + n;
        }
    }
    Ok((out, prefix))
}

impl VideoDecoder {
    pub fn new(t: &Track) -> Result<VideoDecoder, Broken> {
        if t.size.0 as usize * t.size.1 as usize > MAX_PIXELS {
            return Err(Broken);
        }
        let inner = match t.codec {
            Codec::H264 => {
                let (head, prefix) = h264_setup(&t.setup)?;
                Pictures::H264 { decoder: Box::default(), head, prefix, text: Vec::new(), fresh: true }
            }
            Codec::Vp9 => Pictures::Vp9(Box::new(rusty_vp9::Vp9Decoder::new())),
            _ => return Err(Broken),
        };
        Ok(VideoDecoder { inner, colors: t.colors })
    }

    /// Forgets everything before; the next sample has to be a key.
    pub fn reset(&mut self) {
        match &mut self.inner {
            Pictures::H264 { decoder, fresh, .. } => {
                **decoder = rusty_h264_decoder::Decoder::new();
                *fresh = true;
            }
            Pictures::Vp9(d) => **d = rusty_vp9::Vp9Decoder::new(),
        }
    }

    /// The picture of a sample, if it has one to show.
    pub fn decode(&mut self, s: &Sample) -> Result<Option<Picture>, Broken> {
        let colors = self.colors;
        careful(|| match &mut self.inner {
            Pictures::H264 { decoder, head, prefix, text, fresh } => {
                text.clear();
                if std::mem::take(fresh) {
                    text.extend_from_slice(head);
                }
                let mut rest = &s.data[..];
                while let Some((n, tail)) = rest.split_at_checked(*prefix) {
                    let n = n.iter().fold(0usize, |v, b| v << 8 | usize::from(*b));
                    let (unit, tail) = tail.split_at_checked(n).ok_or(Broken)?;
                    text.extend(MARK);
                    text.extend_from_slice(unit);
                    rest = tail;
                }
                let f = decoder.decode(text).map_err(|_| Broken)?;
                f.map(|f| from_h264(f, colors)).transpose()
            }
            Pictures::Vp9(d) => {
                let mut last = None;
                d.push(&s.data, None).map_err(|_| Broken)?;
                loop {
                    match d.next_frame() {
                        Ok(f) => last = Some(from_vp9(f, colors)?),
                        Err(rusty_vp9::Error::Again) => return Ok(last),
                        Err(_) => return Err(Broken),
                    }
                }
            }
        })
    }

    /// Gives back a picture nobody looks at any more, to be used again.
    pub fn recycle(&mut self, p: Picture) {
        if let Pictures::H264 { decoder, .. } = &mut self.inner {
            let [y, u, v] = p.planes;
            decoder.recycle_frame(YuvFrame { width: p.width, height: p.height, y, u, v });
        }
    }
}

fn from_h264(f: YuvFrame, colors: Colors) -> Result<Picture, Broken> {
    let (w, h) = (f.width, f.height);
    let half = w / 2;
    if w * h > MAX_PIXELS || f.y.len() < w * h || f.u.len().min(f.v.len()) < half * (h / 2) {
        return Err(Broken);
    }
    let planes = [f.y, f.u, f.v];
    Ok(Picture { width: w, height: h, planes, strides: [w, half, half], shared: (1, 1), colors })
}

fn from_vp9(f: rusty_vp9::DecodedFrame, colors: Colors) -> Result<Picture, Broken> {
    let (w, h) = (f.width as usize, f.height as usize);
    if w * h > MAX_PIXELS {
        return Err(Broken);
    }
    let mut planes: [Vec<u8>; 3] = f.planes.try_into().map_err(|_| Broken)?;
    let mut strides: [usize; 3] = f.strides.try_into().map_err(|_| Broken)?;
    if f.bit_depth > 8 {
        // The screen only has eight bits anyway.
        let shift = f.bit_depth - 8;
        for (p, s) in planes.iter_mut().zip(&mut strides) {
            *p = p.as_chunks::<2>().0.iter().map(|b| (u16::from_le_bytes(*b) >> shift).min(255) as u8).collect();
            *s /= 2;
        }
    }
    let shared = (f.subsampling_x.min(1), f.subsampling_y.min(1));
    let p = Picture { width: w, height: h, planes, strides, shared, colors };
    let (cw, ch) = (w.div_ceil(1 << shared.0), h.div_ceil(1 << shared.1));
    let whole = |i: usize, w: usize, h: usize| p.strides[i] >= w && p.planes[i].len() >= p.strides[i] * h;
    if whole(0, w, h) && whole(1, cw, ch) && whole(2, cw, ch) { Ok(p) } else { Err(Broken) }
}

// ---- Sound ----

enum Sounds {
    Aac(Box<rusty_aac::AacDecoder>),
    Opus(Box<opus_pure::OpusDecoder>, Vec<f32>),
}

pub struct AudioDecoder {
    inner: Sounds,
    setup: bytes::Bytes,
}

/// Left and right, one after the other.
#[derive(Debug, Default)]
pub struct Sound {
    pub rate: u32,
    pub samples: Vec<[f32; 2]>,
}

const OPUS_RATE: u32 = 48_000;
/// The longest packet: 120 ms.
const OPUS_FRAMES: usize = 5760;

impl AudioDecoder {
    pub fn new(t: &Track) -> Result<AudioDecoder, Broken> {
        let inner = careful(|| {
            Ok(match t.codec {
                Codec::Aac => {
                    Sounds::Aac(Box::new(rusty_aac::AacDecoder::with_config_bytes(&t.setup).map_err(|_| Broken)?))
                }
                Codec::Opus => {
                    // More than two channels need another kind of decoder.
                    if t.setup.get(9).is_some_and(|c| *c > 2) {
                        return Err(Broken);
                    }
                    let d = opus_pure::OpusDecoder::new(OPUS_RATE as i32, 2).map_err(|_| Broken)?;
                    Sounds::Opus(Box::new(d), vec![0.0; OPUS_FRAMES * 2])
                }
                _ => return Err(Broken),
            })
        })?;
        Ok(AudioDecoder { inner, setup: t.setup.clone() })
    }

    pub fn reset(&mut self) {
        match &mut self.inner {
            Sounds::Aac(d) => {
                if let Ok(new) = rusty_aac::AacDecoder::with_config_bytes(&self.setup) {
                    **d = new;
                }
            }
            Sounds::Opus(d, _) => {
                let _ = d.reset_state();
            }
        }
    }

    pub fn decode(&mut self, s: &Sample) -> Result<Sound, Broken> {
        careful(|| match &mut self.inner {
            Sounds::Aac(d) => {
                let a = d.decode(&s.data, None).map_err(|_| Broken)?;
                Ok(Sound { rate: a.sample_rate, samples: stereo(&a.samples, a.channels.into()) })
            }
            Sounds::Opus(d, out) => {
                let n = d.decode(&s.data, OPUS_FRAMES, out).map_err(|_| Broken)?;
                let samples = out.get(..n * 2).ok_or(Broken)?.as_chunks::<2>().0.to_vec();
                Ok(Sound { rate: OPUS_RATE, samples })
            }
        })
    }
}

/// Mixes any number of channels, in the order of AAC, down to two.
fn stereo(all: &[f32], channels: usize) -> Vec<[f32; 2]> {
    const LESS: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let one = |c: &[f32]| match *c {
        [m] => [m, m],
        [l, r] => [l, r],
        // Centre, left, right, then what is behind, and the deep one last.
        [c, l, r] => [l + c * LESS, r + c * LESS],
        [c, l, r, b] => [l + (c + b) * LESS, r + (c + b) * LESS],
        [c, l, r, bl, br, ..] => [l + (c + bl) * LESS, r + (c + br) * LESS],
        [] => [0.0; 2],
    };
    all.chunks_exact(channels.max(1)).map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::super::{Part, Reader};
    use super::*;

    fn read(file: &[u8], step: usize) -> (Vec<Track>, Vec<Sample>, Option<i64>) {
        let mut r = Reader::detect(file).expect("known");
        let mut out = Vec::new();
        file.chunks(step).for_each(|c| r.push(c, &mut out).expect("valid"));
        let (mut tracks, mut samples, mut length) = (Vec::new(), Vec::new(), None);
        for p in out {
            match p {
                Part::Start { tracks: t, duration } => (tracks, length) = (t, duration),
                Part::Sample(s) => samples.push(s),
            }
        }
        (tracks, samples, length)
    }

    const FILES: [&[u8]; 3] = [
        include_bytes!("../../tests/media/frag.mp4"),
        include_bytes!("../../tests/media/whole.mp4"),
        include_bytes!("../../tests/media/clip.webm"),
    ];

    #[test]
    fn films_come_apart_and_play() {
        for file in FILES {
            let (tracks, samples, _) = read(file, file.len());
            assert_eq!((tracks.clone(), samples.clone()), {
                let (a, b, _) = read(file, 777);
                (a, b)
            });
            for t in &tracks {
                let mut own: Vec<_> = samples.iter().filter(|s| s.track == t.id).cloned().collect();
                if t.codec.is_video() {
                    let mut d = VideoDecoder::new(t).expect("decoder");
                    let pictures: Vec<_> = own.iter().filter_map(|s| d.decode(s).expect("picture")).collect();
                    assert_eq!((t.size, pictures.len()), ((160, 90), 50), "{:?}", t.codec);
                    assert!(pictures.iter().all(|p| (p.width, p.height) == (160, 90)));
                    own.sort_by_key(|s| s.pts);
                    // Without an edit list, reordering delays the start.
                    assert!((0..=80_000).contains(&own[0].pts), "{}", own[0].pts);
                    assert!(own.windows(2).all(|w| (w[1].pts - w[0].pts - 40_000).abs() <= 1000));
                    assert!(own.iter().filter(|s| s.key).count() >= 2);
                } else {
                    let mut d = AudioDecoder::new(t).expect("decoder");
                    let sounds: Vec<_> = own.iter().map(|s| d.decode(s).expect("sound")).collect();
                    let n: usize = sounds.iter().map(|s| s.samples.len()).sum();
                    assert!((95_000..101_000).contains(&n) && sounds[0].rate == 48_000, "{n}");
                    let loud = sounds.iter().flat_map(|s| &s.samples).map(|s| s[0].abs()).fold(0.0, f32::max);
                    assert!((0.08..0.2).contains(&loud), "{loud}");
                }
            }
        }
        let (_, _, length) = read(FILES[1], 5000);
        assert!(length.is_some_and(|l| (1_990_000..2_100_000).contains(&l)), "{length:?}");
    }

    #[test]
    fn broken_films_do_no_harm() {
        let mut seed = 9u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 8) as usize
        };
        for file in FILES {
            for round in 0..24 {
                let mut b = file.to_vec();
                for _ in 0..1 + round % 12 {
                    let at = if round % 2 == 0 { next() % 1500 } else { next() % b.len() };
                    b[at] = next() as u8;
                }
                b.truncate(b.len() - next() % 2 * (next() % b.len()));
                let Some(mut r) = Reader::detect(&b) else { continue };
                let mut out = Vec::new();
                let _ = b.chunks(1 + next() % 5000).try_for_each(|c| r.push(c, &mut out));
                let mut decoders: Vec<(u64, VideoDecoder)> = Vec::new();
                let mut ears: Vec<(u64, AudioDecoder)> = Vec::new();
                for p in out.into_iter().take(40) {
                    match p {
                        Part::Start { tracks, .. } => {
                            for t in tracks {
                                decoders.extend(VideoDecoder::new(&t).ok().map(|d| (t.id, d)));
                                ears.extend(AudioDecoder::new(&t).ok().map(|d| (t.id, d)));
                            }
                        }
                        Part::Sample(s) => {
                            for (_, d) in decoders.iter_mut().filter(|(id, _)| *id == s.track) {
                                let _ = d.decode(&s);
                            }
                            for (_, d) in ears.iter_mut().filter(|(id, _)| *id == s.track) {
                                let _ = d.decode(&s);
                            }
                        }
                    }
                }
            }
        }
    }
}
