//! The decoders, all of them written in Rust. Files are hostile: whatever a
//! decoder does with one, only that film stops.

use super::{Broken, Codec, Colors, Sample, Track};
use rusty_h264_common::YuvFrame;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Larger pictures are refused.
pub const MAX_PIXELS: usize = 4096 * 2304;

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

pub fn careful<T>(f: impl FnOnce() -> Result<T, Broken>) -> Result<T, Broken> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(Err(Broken))
}

enum Pictures {
    H264 {
        decoder: Box<rusty_h264_decoder::Decoder>,
        text: NalText,
    },
    Vp8(Box<vp8_decoder::Decoder>),
    Vp9(Box<rusty_vp9::Vp9Decoder>),
    Av1 {
        decoder: rusty_av1d::Decoder,
        /// Settings that some files only have at the beginning.
        head: bytes::Bytes,
        fresh: bool,
        /// Memory of pictures nobody looks at any more.
        pool: Vec<[Vec<u8>; 3]>,
    },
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

fn h265_setup(b: &[u8]) -> Result<(Vec<u8>, usize), Broken> {
    if b.is_empty() {
        return Ok((Vec::new(), 4));
    }
    let prefix = usize::from(b.get(21).ok_or(Broken)? & 3) + 1;
    let number =
        |at: usize| b.get(at..at + 2).and_then(|b| b.first_chunk()).map(|n| usize::from(u16::from_be_bytes(*n)));
    let mut out = Vec::new();
    let mut at = 23;
    for _ in 0..*b.get(22).ok_or(Broken)? {
        let count = number(at + 1).ok_or(Broken)?;
        at += 3;
        for _ in 0..count {
            let n = number(at).ok_or(Broken)?;
            out.extend(MARK);
            out.extend(b.get(at + 2..at + 2 + n).ok_or(Broken)?);
            at += 2 + n;
        }
    }
    Ok((out, prefix))
}

/// Samples the way decoders of H.264 and H.265 read them: with a mark before each part
/// instead of its length.
pub struct NalText {
    /// Settings that some files only have at the beginning.
    head: Vec<u8>,
    /// Bytes that say how long each part of a sample is.
    prefix: usize,
    text: Vec<u8>,
    fresh: bool,
}

impl NalText {
    pub fn new(setup: &[u8]) -> Result<NalText, Broken> {
        let (head, prefix) = h264_setup(setup)?;
        Ok(NalText { head, prefix, text: Vec::new(), fresh: true })
    }

    /// The same with an `hvcC` box.
    pub fn h265(setup: &[u8]) -> Result<NalText, Broken> {
        let (head, prefix) = h265_setup(setup)?;
        Ok(NalText { head, prefix, text: Vec::new(), fresh: true })
    }

    /// The next one gets the settings again.
    pub fn restart(&mut self) {
        self.fresh = true;
    }

    pub fn whole(&mut self, sample: &[u8]) -> Result<&[u8], Broken> {
        self.text.clear();
        if std::mem::take(&mut self.fresh) {
            self.text.extend_from_slice(&self.head);
        }
        let mut rest = sample;
        while let Some((n, tail)) = rest.split_at_checked(self.prefix) {
            let n = n.iter().fold(0usize, |v, b| v << 8 | usize::from(*b));
            let (unit, tail) = tail.split_at_checked(n).ok_or(Broken)?;
            self.text.extend(MARK);
            self.text.extend_from_slice(unit);
            rest = tail;
        }
        Ok(&self.text)
    }
}

impl VideoDecoder {
    pub fn new(t: &Track) -> Result<VideoDecoder, Broken> {
        if t.size.0 as usize * t.size.1 as usize > MAX_PIXELS {
            return Err(Broken);
        }
        let inner = match t.codec {
            Codec::H264 => Pictures::H264 { decoder: Box::default(), text: NalText::new(&t.setup)? },
            Codec::Vp8 => Pictures::Vp8(Box::new(vp8_decoder::Decoder::new())),
            Codec::Vp9 => Pictures::Vp9(Box::new(rusty_vp9::Vp9Decoder::new())),
            Codec::Av1 => {
                let mut settings = rusty_av1d::Settings::new();
                // A sample has to give its own picture, so nothing may wait
                // for the next one; the threads share the parts of a picture.
                settings.set_max_frame_delay(1);
                settings.set_n_threads(std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 6)) as u32);
                settings.set_frame_size_limit(MAX_PIXELS as u32);
                let decoder = careful(|| rusty_av1d::Decoder::with_settings(&settings).map_err(|_| Broken))?;
                Pictures::Av1 { decoder, head: t.setup.clone(), fresh: true, pool: Vec::new() }
            }
            _ => return Err(Broken),
        };
        Ok(VideoDecoder { inner, colors: t.colors })
    }

    /// Forgets everything before; the next sample has to be a key.
    pub fn reset(&mut self) {
        match &mut self.inner {
            Pictures::H264 { decoder, text } => {
                **decoder = rusty_h264_decoder::Decoder::new();
                text.restart();
            }
            Pictures::Vp8(d) => d.reset(),
            Pictures::Vp9(d) => **d = rusty_vp9::Vp9Decoder::new(),
            Pictures::Av1 { decoder, fresh, .. } => {
                decoder.flush();
                *fresh = true;
            }
        }
    }

    /// The picture of a sample, if it has one to show.
    pub fn decode(&mut self, s: &Sample) -> Result<Option<Picture>, Broken> {
        let colors = self.colors;
        careful(|| match &mut self.inner {
            Pictures::H264 { decoder, text } => {
                let f = decoder.decode(text.whole(&s.data)?).map_err(|_| Broken)?;
                f.map(|f| from_h264(f, colors)).transpose()
            }
            Pictures::Vp8(d) => d.decode(&s.data).map_err(|_| Broken)?.map(|p| from_vp8(&p, colors)).transpose(),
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
            Pictures::Av1 { decoder, head, fresh, pool } => {
                let data = if std::mem::take(fresh) { [&head[..], &s.data[..]].concat() } else { s.data.to_vec() };
                if data.is_empty() {
                    return Ok(None);
                }
                let mut last = None;
                let mut sent = decoder.send_data(data.into(), None, None, None);
                loop {
                    match decoder.get_picture() {
                        Ok(p) => last = Some(p),
                        Err(rusty_av1d::Rav1dError::TryAgain) if sent.is_ok() => break,
                        Err(rusty_av1d::Rav1dError::TryAgain) => {}
                        Err(_) => return Err(Broken),
                    }
                    match sent {
                        Ok(()) => {}
                        Err(rusty_av1d::Rav1dError::TryAgain) => sent = decoder.send_pending_data(),
                        Err(_) => return Err(Broken),
                    }
                }
                last.map(|p| from_av1(&p, colors, pool.pop().unwrap_or_default())).transpose()
            }
        })
    }

    /// Gives back a picture nobody looks at any more, to be used again.
    pub fn recycle(&mut self, p: Picture) {
        match &mut self.inner {
            Pictures::H264 { decoder, .. } => {
                let [y, u, v] = p.planes;
                decoder.recycle_frame(YuvFrame { width: p.width, height: p.height, y, u, v });
            }
            Pictures::Av1 { pool, .. } if pool.len() < 4 => pool.push(p.planes),
            _ => {}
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

/// Numbers with more than eight bits, two bytes each, as nearly the same with
/// eight: the screen has no more anyway.
fn shorten(row: &[u8], bits: usize, out: &mut Vec<u8>) {
    let shift = bits.clamp(9, 16) - 8;
    let half = 1u32 << (shift - 1);
    out.extend(
        row.as_chunks::<2>().0.iter().map(|b| ((u32::from(u16::from_le_bytes(*b)) + half) >> shift).min(255) as u8),
    );
}

fn from_av1(p: &rusty_av1d::Picture, colors: Colors, mut planes: [Vec<u8>; 3]) -> Result<Picture, Broken> {
    use rusty_av1d::{PixelLayout, PlanarImageComponent as C, pixel::YUVRange};
    let (w, h, bits) = (p.width() as usize, p.height() as usize, p.bit_depth());
    if w * h > MAX_PIXELS {
        return Err(Broken);
    }
    let shared = match p.pixel_layout() {
        PixelLayout::I420 | PixelLayout::I400 => (1, 1),
        PixelLayout::I422 => (1, 0),
        PixelLayout::I444 => (0, 0),
    };
    let (cw, ch) = (w.div_ceil(1 << shared.0), h.div_ceil(1 << shared.1));
    for ((plane, c), (w, h)) in planes.iter_mut().zip([C::Y, C::U, C::V]).zip([(w, h), (cw, ch), (cw, ch)]) {
        plane.clear();
        if c != C::Y && p.pixel_layout() == PixelLayout::I400 {
            plane.resize(w * h, 128);
            continue;
        }
        let (from, stride) = (p.plane(c), p.stride(c) as usize);
        plane.reserve(w * h);
        for y in 0..h {
            let row = from.get(y * stride..).ok_or(Broken)?;
            if bits > 8 {
                shorten(row.get(..w * 2).ok_or(Broken)?, bits, plane);
            } else {
                plane.extend_from_slice(row.get(..w).ok_or(Broken)?);
            }
        }
    }
    // The film itself knows best, unless it says that it does not (2).
    let known = |own: u8, file: Option<u8>| if own == 2 { file } else { Some(own) };
    let colors = Colors {
        matrix: known(p.matrix_coefficients() as u8, colors.matrix),
        transfer: known(p.transfer_characteristic() as u8, colors.transfer),
        full: p.color_range() == YUVRange::Full,
    };
    Ok(Picture { width: w, height: h, planes, strides: [w, cw, cw], shared, colors })
}

fn from_vp8(p: &vp8_decoder::Picture, colors: Colors) -> Result<Picture, Broken> {
    let (w, h) = (p.width as usize, p.height as usize);
    if w * h > MAX_PIXELS {
        return Err(Broken);
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let copy = |from: &[u8], stride: usize, w: usize, h: usize| {
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            out.extend_from_slice(from.get(y * stride..).and_then(|r| r.get(..w)).ok_or(Broken)?);
        }
        Ok(out)
    };
    let colored = [p.u, p.v].map(|c| copy(c, p.uv_stride, cw, ch));
    let [u, v] = colored;
    let planes = [copy(p.y, p.y_stride, w, h)?, u?, v?];
    Ok(Picture { width: w, height: h, planes, strides: [w, cw, cw], shared: (1, 1), colors })
}

fn from_vp9(f: rusty_vp9::DecodedFrame, colors: Colors) -> Result<Picture, Broken> {
    let (w, h) = (f.width as usize, f.height as usize);
    if w * h > MAX_PIXELS {
        return Err(Broken);
    }
    let mut planes: [Vec<u8>; 3] = f.planes.try_into().map_err(|_| Broken)?;
    let mut strides: [usize; 3] = f.strides.try_into().map_err(|_| Broken)?;
    if f.bit_depth > 8 {
        for (p, s) in planes.iter_mut().zip(&mut strides) {
            let mut short = Vec::with_capacity(p.len() / 2);
            shorten(p, f.bit_depth as usize, &mut short);
            (*p, *s) = (short, *s / 2);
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
    Mp3(Box<rusty_mp3::Mp3Decoder>),
    Flac(Box<rusty_flac::FrameDecoder>, Vec<f32>),
    Vorbis(Box<rusty_vorbis::decode::Decoder>, Vec<f32>),
    /// Kind and bits of the numbers, rate and channels.
    Pcm([u8; 2], u32, usize),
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
                Codec::Mp3 => Sounds::Mp3(Box::default()),
                Codec::Flac => {
                    let info = rusty_flac::StreamInfo::parse(&t.setup).map_err(|_| Broken)?;
                    Sounds::Flac(Box::new(rusty_flac::FrameDecoder::new(info).map_err(|_| Broken)?), Vec::new())
                }
                Codec::Vorbis => {
                    let [a, b, c] = super::music::vorbis_parts(&t.setup).ok_or(Broken)?;
                    let d = super::music::new_vorbis(a, b, c)?;
                    let room = vec![0.0; d.max_frames_per_packet() * d.channels()];
                    Sounds::Vorbis(Box::new(d), room)
                }
                Codec::Pcm => {
                    let numbers = *t.setup.first_chunk().ok_or(Broken)?;
                    Sounds::Pcm(numbers, t.size.0, t.size.1.clamp(1, 8) as usize)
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
            Sounds::Mp3(d) => **d = Default::default(),
            Sounds::Vorbis(d, _) => d.reset(),
            Sounds::Flac(..) | Sounds::Pcm(..) => {}
        }
    }

    /// Up to `frames` of what was lost, by what came before and by `next`, the
    /// packet behind it, which may have a rough copy.
    pub fn make_up(&mut self, next: &[u8], frames: usize) -> Result<Vec<super::sound::Frame>, Broken> {
        let Sounds::Opus(d, out) = &mut self.inner else { return Err(Broken) };
        careful(|| {
            let n = d.decode_fec(next, frames.min(OPUS_FRAMES), out).map_err(|_| Broken)?;
            Ok(out.get(..n * 2).ok_or(Broken)?.as_chunks::<2>().0.to_vec())
        })
    }

    pub fn decode(&mut self, s: &Sample) -> Result<Sound, Broken> {
        careful(|| match &mut self.inner {
            Sounds::Aac(d) => {
                let a = d.decode(&s.data, None).map_err(|_| Broken)?;
                Ok(Sound { rate: a.sample_rate, samples: stereo(&a.samples, a.channels.into(), &AAC) })
            }
            Sounds::Mp3(d) => {
                d.push(&s.data);
                // Each sample is a whole frame: it must not wait for the next.
                d.flush();
                let mut sound = Sound::default();
                while let Ok(a) = d.next_frame() {
                    sound.rate = a.sample_rate;
                    sound.samples.extend(stereo(&a.samples, a.channels.into(), &AAC));
                }
                Ok(sound)
            }
            Sounds::Flac(d, out) => {
                out.clear();
                d.decode_frame_interleaved(&s.data, out).map_err(|_| Broken)?;
                let info = d.streaminfo();
                Ok(Sound { rate: info.sample_rate, samples: stereo(out, info.channels as usize, &WAVE) })
            }
            Sounds::Vorbis(d, out) => {
                let n = d.decode_interleaved(&s.data, out).map_err(|_| Broken)? * d.channels();
                Ok(Sound { rate: d.sample_rate(), samples: stereo(&out[..n], d.channels(), &VORBIS) })
            }
            Sounds::Pcm(numbers, rate, channels) => {
                Ok(Sound { rate: *rate, samples: stereo(&from_pcm(&s.data, *numbers), *channels, &WAVE) })
            }
            Sounds::Opus(d, out) => {
                let n = d.decode(&s.data, OPUS_FRAMES, out).map_err(|_| Broken)?;
                let samples = out.get(..n * 2).ok_or(Broken)?.as_chunks::<2>().0.to_vec();
                Ok(Sound { rate: OPUS_RATE, samples })
            }
        })
    }
}

fn from_pcm(b: &[u8], [kind, bits]: [u8; 2]) -> Vec<f32> {
    fn all<const N: usize>(b: &[u8], one: impl Fn([u8; N]) -> f32) -> Vec<f32> {
        b.as_chunks::<N>().0.iter().map(|b| one(*b)).collect()
    }
    // Both of the old ways of telephones: three bits say how loud, four are the number.
    let steps = |v: u8| (i32::from(v >> 4 & 7), i32::from(v & 15));
    let signed = |v: i32, positive: bool| if positive { v as f32 / 32_768.0 } else { v as f32 / -32_768.0 };
    match (kind, bits) {
        (1, 8) => all(b, |[b]| (f32::from(b) - 128.0) / 128.0),
        (1, 16) => all(b, |b| f32::from(i16::from_le_bytes(b)) / 32_768.0),
        (1, 24) => all(b, |[a, b, c]| i32::from_le_bytes([0, a, b, c]) as f32 / 2_147_483_648.0),
        (1, _) => all(b, |b| i32::from_le_bytes(b) as f32 / 2_147_483_648.0),
        (3, 32) => all(b, f32::from_le_bytes),
        (3, _) => all(b, |b| f64::from_le_bytes(b) as f32),
        (6, _) => all(b, |[b]| {
            let (e, m) = steps(b ^ 0x55);
            let v = if e == 0 { m << 4 | 8 } else { (m << 4 | 0x108) << (e - 1) };
            signed(v, b & 0x80 != 0)
        }),
        _ => all(b, |[b]| {
            let (e, m) = steps(!b);
            signed(((m << 3 | 0x84) << e) - 0x84, b & 0x80 != 0)
        }),
    }
}

/// Which speaker each channel is for, for every number of channels from three
/// on: Left, Right, Centre, those behind on either side, one Behind, and the
/// Deep one.
type Order = [&'static [u8]; 6];
const AAC: Order = [b"CLR", b"CLRB", b"CLRlr", b"CLRlrD", b"CLRlrBD", b"CLRlrlrD"];
const WAVE: Order = [b"LRC", b"LRlr", b"LRClr", b"LRCDlr", b"LRCDBlr", b"LRCDlrlr"];
const VORBIS: Order = [b"LCR", b"LRlr", b"LCRlr", b"LCRlrD", b"LCRlrBD", b"LCRlrlrD"];

/// Mixes any number of channels down to two.
fn stereo(all: &[f32], channels: usize, order: &Order) -> Vec<[f32; 2]> {
    const LESS: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match channels {
        0 => return Vec::new(),
        1 => return all.iter().map(|m| [*m; 2]).collect(),
        2 => return all.as_chunks::<2>().0.to_vec(),
        _ => {}
    }
    let speakers = order.get(channels - 3).copied().unwrap_or(b"LR");
    let one = |c: &[f32]| {
        c.iter().zip(speakers).fold([0.0; 2], |[l, r], (v, s)| match s {
            b'L' => [l + v, r],
            b'R' => [l, r + v],
            b'l' => [l + v * LESS, r],
            b'r' => [l, r + v * LESS],
            b'D' => [l, r],
            _ => [l + v * LESS, r + v * LESS],
        })
    };
    all.chunks_exact(channels).map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::super::hard::Decoder;
    use super::super::{Part, Reader};
    use super::*;

    fn read(file: &[u8], step: usize) -> (Vec<Track>, Vec<Sample>, Option<i64>) {
        let mut r = Reader::detect(file).expect("known");
        let mut out = Vec::new();
        if let Reader::Music(r) = &mut r {
            r.set_size(Some(file.len() as u64));
        }
        file.chunks(step).for_each(|c| r.push(c, &mut out).expect("valid"));
        let (mut tracks, mut samples, mut length) = (Vec::new(), Vec::new(), None);
        for p in out {
            match p {
                Part::Locked(..) => {}
                Part::Start { tracks: t, duration } => (tracks, length) = (t, duration),
                Part::Sample(s) => samples.push(s),
            }
        }
        (tracks, samples, length)
    }

    const FILES: [&[u8]; 13] = [
        include_bytes!("../../tests/media/frag.mp4"),
        include_bytes!("../../tests/media/whole.mp4"),
        include_bytes!("../../tests/media/clip.webm"),
        include_bytes!("../../tests/media/av1.mp4"),
        include_bytes!("../../tests/media/av1.webm"),
        include_bytes!("../../tests/media/h265.mp4"),
        include_bytes!("../../tests/media/h265-10.mp4"),
        include_bytes!("../../tests/media/vp8.webm"),
        include_bytes!("../../tests/media/clip.mp3"),
        include_bytes!("../../tests/media/clip.aac"),
        include_bytes!("../../tests/media/clip.flac"),
        include_bytes!("../../tests/media/vorbis.ogg"),
        include_bytes!("../../tests/media/opus.ogg"),
    ];

    /// A second of 440 Hz in two channels, in any of the ways of a WAV file.
    fn wave(kind: u16, bits: u16, number: impl Fn(f32) -> Vec<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        for i in 0..8000 {
            let v = (i as f32 * 440.0 * std::f32::consts::TAU / 8000.0).sin() / 2.0;
            data.extend(number(v));
            data.extend(number(-v));
        }
        let mut b = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        b.extend([kind, 2].iter().flat_map(|v| v.to_le_bytes()));
        b.extend([8000, 16_000 * u32::from(bits / 8)].iter().flat_map(|v| v.to_le_bytes()));
        b.extend([bits / 4, bits].iter().flat_map(|v| v.to_le_bytes()));
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }

    #[test]
    fn every_kind_of_wave() {
        let whole = |v: f32| (v * 2_147_483_648.0) as i32;
        let telephone = |v: f32| {
            // The nearest of the 256 numbers.
            let far = |b: &u8, kind| ((from_pcm(&[*b], [kind, 8])[0] - v).abs() * 1e6) as u32;
            [6, 7].map(|kind| (0..=255u8).min_by_key(|b| far(b, kind)).expect("some"))
        };
        for file in [
            wave(1, 8, |v| vec![(v * 128.0 + 128.0) as u8]),
            wave(1, 16, |v| whole(v).to_le_bytes()[2..].to_vec()),
            wave(1, 24, |v| whole(v).to_le_bytes()[1..].to_vec()),
            wave(1, 32, |v| whole(v).to_le_bytes().to_vec()),
            wave(3, 32, |v| v.to_le_bytes().to_vec()),
            wave(3, 64, |v| f64::from(v).to_le_bytes().to_vec()),
            wave(6, 8, |v| vec![telephone(v)[0]]),
            wave(7, 8, |v| vec![telephone(v)[1]]),
        ] {
            let (tracks, samples, length) = read(&file, 100);
            let mut d = AudioDecoder::new(&tracks[0]).expect("decoder");
            let all: Vec<_> = samples.iter().flat_map(|s| d.decode(s).expect("sound").samples).collect();
            assert_eq!((tracks[0].size, all.len(), length), ((8000, 2), 8000, Some(1_000_000)));
            for (i, [l, r]) in all.iter().enumerate() {
                let v = (i as f32 * 440.0 * std::f32::consts::TAU / 8000.0).sin() / 2.0;
                assert!((l - v).abs() < 0.02 && (r + v).abs() < 0.02, "{:?} {i}: {l} {r} {v}", tracks[0].setup);
            }
        }
    }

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
                    let mut d = Decoder::new(t, false).expect("decoder");
                    let mut all: Vec<_> = own.iter().flat_map(|s| d.decode(s).expect("picture")).collect();
                    all.extend(d.finish().expect("the rest"));
                    let mut times: Vec<_> = own.iter().map(|s| s.pts).collect();
                    let mut seen: Vec<_> = all.iter().map(|p| p.0).collect();
                    assert!(!d.is_late() || seen.is_sorted());
                    times.sort_unstable();
                    seen.sort_unstable();
                    assert_eq!(times, seen);
                    let pictures: Vec<_> = all.into_iter().map(|p| p.1).collect();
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
                    let rate = sounds.last().map(|s| s.rate);
                    let n: usize = sounds.iter().map(|s| s.samples.len()).sum();
                    assert!((95_000..101_000).contains(&n) && rate == Some(48_000), "{n}");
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
                let mut decoders: Vec<(u64, Decoder)> = Vec::new();
                let mut ears: Vec<(u64, AudioDecoder)> = Vec::new();
                for p in out.into_iter().take(40) {
                    match p {
                        Part::Locked(..) => {}
                        Part::Start { tracks, .. } => {
                            for t in tracks {
                                decoders.extend(Decoder::new(&t, false).ok().map(|d| (t.id, d)));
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
