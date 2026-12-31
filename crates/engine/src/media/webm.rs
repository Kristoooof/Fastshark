//! WebM, the part of Matroska that pages use.

use super::locks::{Lock, Scheme};
use super::{Broken, Codec, Colors, Part, Sample, Track};
use bytes::{Bytes, BytesMut};
use std::sync::Arc;

const MAX_ELEMENT: u64 = 64 << 20;

mod id {
    pub const EBML: u32 = 0x1A45_DFA3;
    pub const SEGMENT: u32 = 0x1853_8067;
    pub const INFO: u32 = 0x1549_A966;
    pub const SCALE: u32 = 0x002A_D7B1;
    pub const DURATION: u32 = 0x4489;
    pub const TRACKS: u32 = 0x1654_AE6B;
    pub const ENTRY: u32 = 0xAE;
    pub const NUMBER: u32 = 0xD7;
    pub const CODEC: u32 = 0x86;
    pub const PRIVATE: u32 = 0x63A2;
    pub const USUAL_DURATION: u32 = 0x0023_E383;
    pub const VIDEO: u32 = 0xE0;
    pub const WIDTH: u32 = 0xB0;
    pub const HEIGHT: u32 = 0xBA;
    pub const SHOWN_WIDTH: u32 = 0x54B0;
    pub const SHOWN_HEIGHT: u32 = 0x54BA;
    pub const SHOWN_UNIT: u32 = 0x54B2;
    pub const COLOUR: u32 = 0x55B0;
    pub const MATRIX: u32 = 0x55B1;
    pub const RANGE: u32 = 0x55B9;
    pub const TRANSFER: u32 = 0x55BA;
    pub const AUDIO: u32 = 0xE1;
    pub const RATE: u32 = 0xB5;
    pub const CHANNELS: u32 = 0x9F;
    pub const CLUSTER: u32 = 0x1F43_B675;
    pub const TIME: u32 = 0xE7;
    pub const SIMPLE_BLOCK: u32 = 0xA3;
    pub const GROUP: u32 = 0xA0;
    pub const BLOCK: u32 = 0xA1;
    pub const BLOCK_DURATION: u32 = 0x9B;
    pub const REFERENCE: u32 = 0xFB;
    pub const ENCODINGS: u32 = 0x6D80;
    pub const ENCODING: u32 = 0x6240;
    pub const ENCRYPTION: u32 = 0x5035;
    pub const KEY: u32 = 0x47E2;
}

/// A number of variable length. With `whole` its length bits belong to it.
fn number(b: &[u8], whole: bool) -> Option<(u64, usize)> {
    let first = *b.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > 8 {
        // Not a valid number at all: it must not wait for more.
        return Some((0, usize::MAX));
    }
    let bytes = b.get(..n)?;
    let mut v = if whole { u64::from(first) } else { u64::from(first) & ((1 << (8 - n)) - 1) };
    for b in &bytes[1..] {
        v = v << 8 | u64::from(*b);
    }
    Some((v, n))
}

/// Id, size of the content (`None` if unknown) and length of the head.
type Head = (u32, Option<u64>, usize);

fn head(b: &[u8]) -> Option<Result<Head, Broken>> {
    let (id, n) = number(b, true)?;
    if n > 4 {
        return Some(Err(Broken));
    }
    let (size, m) = number(&b[n..], false)?;
    if m > 8 {
        return Some(Err(Broken));
    }
    let unknown = size == (1 << (7 * m)) - 1;
    Some(Ok((id as u32, (!unknown).then_some(size), n + m)))
}

/// Elements one after the other.
fn children(mut b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, size, n) = head(b)?.ok()?;
        let end = size.map_or(b.len(), |s| n.saturating_add(s.min(usize::MAX as u64 / 2) as usize)).min(b.len());
        let inside = &b[n..end];
        b = &b[end..];
        Some((id, inside))
    })
}

fn uint(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |v, b| v << 8 | u64::from(*b))
}

fn float(b: &[u8]) -> f64 {
    match b.len() {
        4 => b.first_chunk().map_or(0.0, |b| f32::from_be_bytes(*b).into()),
        8 => b.first_chunk().map_or(0.0, |b| f64::from_be_bytes(*b)),
        _ => 0.0,
    }
}

struct Info {
    id: u64,
    codec: Codec,
    usual: i64,
    /// Waits until the time of the next one is known.
    held: Option<Sample>,
    /// The name of the key, if it is locked.
    key: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Reader {
    buffer: BytesMut,
    skip: u64,
    /// Nanoseconds per unit of time.
    scale: u64,
    duration: Option<f64>,
    tracks: Vec<Info>,
    /// The time of the current cluster, and how much of it is left if known.
    time: i64,
    cluster: Option<u64>,
}

impl Reader {
    pub fn reset(&mut self) {
        self.buffer.clear();
        (self.skip, self.cluster) = (0, None);
        self.tracks.iter_mut().for_each(|t| t.held = None);
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Part>) -> Result<(), Broken> {
        self.buffer.extend_from_slice(bytes);
        loop {
            if self.skip > 0 {
                let n = self.skip.min(self.buffer.len() as u64);
                self.take(n as usize);
                self.skip -= n;
                if self.skip > 0 {
                    return Ok(());
                }
            }
            if self.cluster == Some(0) {
                self.cluster = None;
                // Nothing in the cluster comes after these.
                self.release(out);
            }
            let Some(h) = head(&self.buffer) else { return Ok(()) };
            let (id, size, n) = h?;
            match id {
                // Look inside.
                id::SEGMENT => {
                    self.take(n);
                    continue;
                }
                id::CLUSTER => {
                    self.release(out);
                    self.take(n);
                    self.cluster = size;
                    continue;
                }
                id::EBML | id::INFO | id::TRACKS | id::TIME | id::SIMPLE_BLOCK | id::GROUP => {}
                _ => {
                    self.take(n);
                    self.skip = size.ok_or(Broken)?;
                    self.shrink(n as u64 + self.skip);
                    continue;
                }
            }
            let size = size.filter(|s| *s <= MAX_ELEMENT).ok_or(Broken)?;
            if (self.buffer.len() as u64) < n as u64 + size {
                return Ok(());
            }
            self.take(n);
            let b = self.take(size as usize);
            self.shrink(n as u64 + size);
            match id {
                id::INFO => {
                    (self.scale, self.duration) = (1_000_000, None);
                    for (id, b) in children(&b) {
                        match id {
                            id::SCALE => self.scale = uint(b).clamp(1, 1 << 40),
                            id::DURATION => self.duration = Some(float(b)),
                            _ => {}
                        }
                    }
                }
                id::TRACKS => self.beginning(&b, out)?,
                id::TIME => self.time = self.micros(uint(&b) as i64),
                id::SIMPLE_BLOCK => self.block(&b, None, None, out)?,
                id::GROUP => {
                    let find = |id: u32| children(&b).find(|(i, _)| *i == id).map(|(_, b)| b);
                    let inner = find(id::BLOCK).ok_or(Broken)?;
                    let duration = find(id::BLOCK_DURATION).map(|b| self.micros(uint(b) as i64));
                    let key = find(id::REFERENCE).is_none();
                    let inner = b.slice_ref(inner);
                    self.block(&inner, duration, Some(key), out)?;
                }
                _ => {}
            }
        }
    }

    fn take(&mut self, n: usize) -> Bytes {
        self.buffer.split_to(n).freeze()
    }

    /// So much of the cluster is done.
    fn shrink(&mut self, n: u64) {
        if let Some(c) = &mut self.cluster {
            *c = c.saturating_sub(n);
        }
    }

    fn micros(&self, t: i64) -> i64 {
        let scale = if self.scale == 0 { 1_000_000 } else { self.scale };
        (i128::from(t) * i128::from(scale) / 1000).clamp(i64::MIN as i128 / 4, i64::MAX as i128 / 4) as i64
    }

    fn beginning(&mut self, b: &[u8], out: &mut Vec<Part>) -> Result<(), Broken> {
        let (mut tracks, mut locked) = (Vec::new(), Vec::new());
        self.tracks.clear();
        for (_, b) in children(b).filter(|(id, _)| *id == id::ENTRY) {
            let find = |b: &'_ [u8], id: u32| children(b).find(|(i, _)| *i == id).map(|(_, b)| b.to_vec());
            let number = |b: &[u8], id: u32| find(b, id).map(|b| uint(&b));
            let codec = match find(b, id::CODEC).as_deref() {
                Some(b"V_VP8") => Codec::Vp8,
                Some(b"V_VP9") => Codec::Vp9,
                Some(b"V_MPEGH/ISO/HEVC") => Codec::H265,
                Some(b"V_MPEG4/ISO/AVC") => Codec::H264,
                Some(b"A_OPUS") => Codec::Opus,
                Some(b"A_AAC") => Codec::Aac,
                Some(b"V_AV1") => Codec::Av1,
                Some(b"A_VORBIS") => Codec::Vorbis,
                Some(b"A_FLAC") => Codec::Flac,
                Some(b"A_MPEG/L3") => Codec::Mp3,
                _ => continue,
            };
            let id = number(b, id::NUMBER).ok_or(Broken)?;
            let side = |v: Option<u64>| v.unwrap_or(0).min(1 << 16) as u32;
            let (mut size, mut shown, mut colors) = ((48_000, 2), None, Colors::default());
            if let Some(v) = find(b, id::VIDEO) {
                size = (side(number(&v, id::WIDTH)), side(number(&v, id::HEIGHT)));
                let other = (side(number(&v, id::SHOWN_WIDTH)), side(number(&v, id::SHOWN_HEIGHT)));
                shown = Some(other).filter(|s| s.0 > 0 && s.1 > 0 && number(&v, id::SHOWN_UNIT).unwrap_or(0) == 0);
                if let Some(c) = find(&v, id::COLOUR) {
                    colors.matrix = number(&c, id::MATRIX).map(|m| m.min(255) as u8);
                    colors.transfer = number(&c, id::TRANSFER).map(|m| m.min(255) as u8);
                    colors.full = number(&c, id::RANGE) == Some(2);
                }
            }
            if let Some(a) = find(b, id::AUDIO) {
                let rate = find(&a, id::RATE).map_or(8000.0, |b| float(&b));
                size = (rate as u32, side(number(&a, id::CHANNELS)).max(1));
            }
            let usual = number(b, id::USUAL_DURATION).map_or(0, |n| (n / 1000).min(10_000_000) as i64);
            let key = [id::ENCODINGS, id::ENCODING, id::ENCRYPTION, id::KEY];
            let key = key.into_iter().try_fold(b.to_vec(), |b, id| find(&b, id));
            if let Some(k) = &key {
                locked.push(Part::Locked("webm", k.clone().into()));
            }
            self.tracks.push(Info { id, codec, usual, held: None, key });
            let mut setup: Bytes = find(b, id::PRIVATE).unwrap_or_default().into();
            // Only the part that describes the sound or the pictures.
            match codec {
                Codec::Av1 => setup = setup.slice(4.min(setup.len())..),
                Codec::Flac => setup = setup.slice(8.min(setup.len())..),
                _ => {}
            }
            tracks.push(Track { id, codec, setup, size, shown: shown.unwrap_or(size), colors });
        }
        if tracks.is_empty() {
            return Err(Broken);
        }
        let duration = self.duration.filter(|d| *d > 0.0 && *d < 1e15);
        let duration = duration.map(|d| (d * self.scale.max(1) as f64 / 1000.0) as i64);
        out.push(Part::Start { tracks, duration });
        out.append(&mut locked);
        Ok(())
    }

    fn block(
        &mut self,
        b: &Bytes,
        duration: Option<i64>,
        key: Option<bool>,
        out: &mut Vec<Part>,
    ) -> Result<(), Broken> {
        let (track, n) = number(b, false).filter(|(_, n)| *n <= 8).ok_or(Broken)?;
        let rest = b.get(n..).ok_or(Broken)?;
        let [a, c, flags, ..] = *rest else { return Err(Broken) };
        let time = self.time + self.micros(i16::from_be_bytes([a, c]).into());
        let Some(t) = self.tracks.iter_mut().find(|t| t.id == track) else { return Ok(()) };
        let mut data = b.slice(n + 3..);
        let mut pieces = Vec::new();
        match flags >> 1 & 3 {
            0 => pieces.push(data),
            lacing => {
                // Several samples in one block; rare, and only with sound.
                let count = usize::from(*data.first().ok_or(Broken)?) + 1;
                let mut at = 1;
                let mut sizes = Vec::new();
                match lacing {
                    2 => sizes = vec![(data.len() - 1) / count; count - 1],
                    1 => {
                        for _ in 1..count {
                            let mut n = 0;
                            loop {
                                let v = *data.get(at).ok_or(Broken)?;
                                at += 1;
                                n += usize::from(v);
                                if v < 255 {
                                    break;
                                }
                            }
                            sizes.push(n);
                        }
                    }
                    _ => {
                        let mut last = 0i64;
                        for i in 1..count {
                            let (v, n) = number(data.get(at..).ok_or(Broken)?, false).ok_or(Broken)?;
                            if n > 8 {
                                return Err(Broken);
                            }
                            at += n;
                            last = if i == 1 { v as i64 } else { last + v as i64 - ((1 << (7 * n - 1)) - 1) };
                            sizes.push(usize::try_from(last).map_err(|_| Broken)?);
                        }
                    }
                }
                data = data.slice(at.min(data.len())..);
                for n in sizes {
                    if n > data.len() {
                        return Err(Broken);
                    }
                    pieces.push(data.split_to(n));
                }
                pieces.push(data);
            }
        }
        let key = !t.codec.is_video() || key.unwrap_or(flags & 0x80 != 0);
        let count = pieces.len() as i64;
        let mut time = time;
        for mut data in pieces {
            let lock = match &t.key {
                Some(k) => lock(k, &mut data)?.map(Arc::new),
                None => None,
            };
            let own = match t.codec {
                Codec::Opus if lock.is_none() => opus_duration(&data),
                _ => duration.map(|d| d / count),
            };
            if let Some(mut old) = t.held.take() {
                let gap = time - old.pts;
                if gap > 0 && gap < 10_000_000 {
                    old.duration = gap;
                    t.usual = gap;
                }
                out.push(Part::Sample(old));
            }
            let s = Sample { track, dts: time, pts: time, duration: own.unwrap_or(t.usual).max(1), key, data, lock };
            time += s.duration;
            // Only those that do not know how long they last have to wait.
            if own.is_some() { out.push(Part::Sample(s)) } else { t.held = Some(s) }
        }
        Ok(())
    }

    fn release(&mut self, out: &mut Vec<Part>) {
        for t in &mut self.tracks {
            if let Some(mut s) = t.held.take() {
                if s.duration <= 1 {
                    s.duration = 33_333;
                }
                out.push(Part::Sample(s));
            }
        }
    }
}

/// Before the bytes of a sample it says how it is locked, if it is.
fn lock(key: &[u8], data: &mut Bytes) -> Result<Option<Lock>, Broken> {
    let mut take = |n: usize| if n <= data.len() { Ok(data.split_to(n)) } else { Err(Broken) };
    let signs = take(1)?[0];
    if signs & 1 == 0 {
        return Ok(None);
    }
    let mut iv = [0; 16];
    iv[..8].copy_from_slice(&take(8)?);
    let mut parts = Vec::new();
    if signs & 2 != 0 {
        // The places where it changes, first from open to locked.
        let n = usize::from(take(1)?[0]);
        let places = take(n * 4)?;
        let mut all: Vec<u32> = places.as_chunks::<4>().0.iter().map(|c| u32::from_be_bytes(*c)).collect();
        all.push(u32::try_from(data.len()).map_err(|_| Broken)?);
        let mut last = 0;
        for two in all.chunks(2) {
            let mut size = |to: u32| {
                let n = to.checked_sub(last).ok_or(Broken);
                last = to;
                n
            };
            let open = size(two[0])?;
            parts.push((open, two.get(1).map_or(Ok(0), |to| size(*to))?));
        }
    }
    Ok(Some(Lock { key: key.to_vec(), scheme: Scheme::default(), iv, parts }))
}

/// How long a packet of Opus lasts, from its first two bytes.
pub fn opus_duration(b: &[u8]) -> Option<i64> {
    let toc = *b.first()?;
    let frame = match toc >> 3 {
        c @ 0..12 => [10_000, 20_000, 40_000, 60_000][usize::from(c & 3)],
        c @ 12..16 => [10_000, 20_000][usize::from(c & 1)],
        c => [2_500, 5_000, 10_000, 20_000][usize::from(c & 3)],
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => i64::from(b.get(1)? & 63),
    };
    Some((frame * count).clamp(2_500, 120_000))
}
