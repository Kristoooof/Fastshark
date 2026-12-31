//! Files with nothing but sound: MP3, AAC, FLAC, WAV and Ogg.
//!
//! Only some of them say when a piece is played, so the reader has to know
//! where in the file it is. Times are counted in samples until they leave.

use super::{Broken, Codec, Colors, Part, Sample, Track, micros};
use bytes::{Bytes, BytesMut};
use rusty_vorbis::decode::Decoder as Vorbis;

/// No piece is longer; more than that without one is no such file.
const MAX_PIECE: usize = 16 << 20;
/// Samples of a WAV file that are played as one.
const WAVE_PIECE: usize = 2048;
const TRACK: u64 = 1;

/// What the beginning of a file told.
#[derive(Clone, Copy, Default)]
struct Known {
    rate: u32,
    channels: u32,
    /// Where the sound begins and ends.
    from: u64,
    to: Option<u64>,
    /// Samples in all of it, and those at the start that nobody should hear.
    total: Option<i64>,
    skip: i64,
}

enum Kind {
    Frames {
        is_mp3: bool,
        table: Option<Box<[u8; 100]>>,
    },
    Flac {
        block: u32,
    },
    /// Bytes for one moment, and what the numbers are: kind and bits.
    Wave {
        align: usize,
        numbers: [u8; 2],
    },
    Ogg(Ogg),
}

pub struct Reader {
    kind: Kind,
    known: Known,
    /// The beginning has been read.
    begun: bool,
    /// Where in the file the buffer starts.
    at: u64,
    buffer: BytesMut,
    skip: u64,
    /// The time of the next piece; after a jump it is not known.
    time: Option<i64>,
    /// How far the buffer was searched for the end of a piece.
    seen: usize,
    size: Option<u64>,
    ended: bool,
}

/// One piece of MP3 or AAC as its first bytes describe it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Head {
    length: usize,
    /// Bytes that do not belong to the sound.
    front: usize,
    samples: u32,
    rate: u32,
    channels: u32,
    /// What must be the same in all of a file.
    same: [u8; 2],
}

fn mp3_head(b: &[u8]) -> Option<Head> {
    let &[0xFF, b1, b2, b3, ..] = b else { return None };
    let (version, layer) = (b1 >> 3 & 3, b1 >> 1 & 3);
    let (speed, rate) = (usize::from(b2 >> 4), usize::from(b2 >> 2 & 3));
    if b1 < 0xE0 || version == 1 || layer == 0 || speed == 0 || speed == 15 || rate == 3 {
        return None;
    }
    let first = version == 3;
    #[rustfmt::skip]
    let speeds: [u32; 14] = match (first, layer) {
        (true, 3) => [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
        (true, 2) => [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
        (true, _) => [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        (false, 3) => [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
        (false, _) => [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let speed = speeds[speed - 1] * 1000;
    let rate = [44_100, 48_000, 32_000][rate] >> [2, 0, 1, 0][usize::from(version)];
    let more = u32::from(b2 >> 1 & 1);
    let (length, samples) = match (layer, first) {
        (3, _) => ((12 * speed / rate + more) * 4, 384),
        (1, false) => (72 * speed / rate + more, 576),
        _ => (144 * speed / rate + more, 1152),
    };
    let channels = if b3 >> 6 == 3 { 1 } else { 2 };
    Some(Head { length: length as usize, front: 0, samples, rate, channels, same: [b1 & 0x1E, b2 & 12] })
}

/// The index of a rate in the standard of AAC is all that its setup needs.
const AAC_RATES: [u32; 13] =
    [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350];

fn aac_head(b: &[u8]) -> Option<Head> {
    let &[0xFF, b1, b2, b3, b4, b5, ..] = b else { return None };
    let rate = *AAC_RATES.get(usize::from(b2 >> 2 & 15))?;
    let front = if b1 & 1 == 1 { 7 } else { 9 };
    let length = usize::from(b3 & 3) << 11 | usize::from(b4) << 3 | usize::from(b5 >> 5);
    let channels = u32::from((b2 & 1) << 2 | b3 >> 6);
    if b1 & 0xF6 != 0xF0 || length <= front || channels == 0 {
        return None;
    }
    Some(Head { length, front, samples: 1024, rate, channels, same: [b2 & 0xFD, b3 & 0xC0] })
}

/// Length of the notes in front of the sound.
fn notes(b: &[u8]) -> Option<usize> {
    let b = b.strip_prefix(b"ID3")?.first_chunk::<7>()?;
    let size = b[3..].iter().fold(0, |v, b| v << 7 | usize::from(b & 127));
    Some(10 + size + if b[2] & 0x10 != 0 { 10 } else { 0 })
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, b| v << 8 | u64::from(*b))
}

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |v, b| v << 8 | u64::from(*b))
}

/// What the first piece of an MP3 file says about all of it, if it is one of
/// those without sound.
fn mp3_summary(b: &[u8], h: &Head, k: &mut Known) -> Option<Option<Box<[u8; 100]>>> {
    let first = h.same[0] >> 3 == 3;
    let at = 4 + match (first, h.channels) {
        (true, 2) => 32,
        (false, 1) => 9,
        _ => 17,
    };
    let whole = |frames: u64| (frames * u64::from(h.samples)) as i64;
    if b.get(36..40) == Some(b"VBRI") {
        k.total = b.get(50..54).map(|b| whole(be(b)));
        return Some(None);
    }
    let mut b = b.get(at..)?;
    let is_steady = b.starts_with(b"Info");
    if !is_steady && !b.starts_with(b"Xing") {
        return None;
    }
    let mut take = |n: usize| {
        let (a, c) = b.split_at_checked(n).unwrap_or_default();
        b = c;
        a
    };
    take(4);
    let flags = be(take(4));
    let frames = if flags & 1 != 0 { be(take(4)) } else { 0 };
    if flags & 2 != 0 {
        take(4);
    }
    let table = if flags & 4 != 0 { take(100).try_into().ok().map(Box::new) } else { None };
    if flags & 8 != 0 {
        take(4);
    }
    take(21);
    let around = be(take(3)) as i64;
    let (before, after) = if frames > 0 && around > 0 { (around >> 12, around & 0xFFF) } else { (0, 0) };
    if frames > 0 {
        k.total = Some((whole(frames) - before - after).max(0));
    }
    // Every decoder adds some at the start as well.
    k.skip = if before > 0 { before + 529 } else { 0 };
    Some(table.filter(|_| !is_steady))
}

/// Place of the first sample, how many there are, and the length of the head.
fn flac_head(b: &[u8], block: u32) -> Option<(i64, u32)> {
    let &[0xFF, b1, b2, b3, first, ..] = b else { return None };
    if b1 & 0xFE != 0xF8 || b2 >> 4 == 0 || b2 & 15 == 15 || b3 >> 4 > 10 || b3 & 1 != 0 {
        return None;
    }
    let more = first.leading_ones() as usize;
    if more == 1 || more > 7 {
        return None;
    }
    let mut at = 4 + more.max(1);
    let mut n = if more == 0 { u64::from(first) } else { u64::from(first) & (0x7F >> more) };
    for b in b.get(5..at)? {
        n = n << 6 | u64::from(b & 63);
    }
    let mut take = |n: usize| {
        at += n;
        b.get(at - n..at).map(|b| be(b) as u32)
    };
    let samples = match b2 >> 4 {
        1 => 192,
        c @ 2..=5 => 576 << (c - 2),
        6 => take(1)? + 1,
        7 => take(2)? + 1,
        c => 256 << (c - 8),
    };
    take(match b2 & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    });
    let sum = b
        .get(..at)?
        .iter()
        .fold(0u8, |c, b| (0..8).fold(c ^ b, |c, _| if c & 0x80 != 0 { c << 1 ^ 7 } else { c << 1 }));
    if *b.get(at)? != sum {
        return None;
    }
    let place = if b1 & 1 == 1 { n } else { n * u64::from(block) };
    Some((place.min(1 << 40) as i64, samples))
}

/// Rate, channels and samples from the description of a FLAC file.
fn flac_known(b: &[u8], k: &mut Known) -> Result<u32, Broken> {
    let b = b.first_chunk::<34>().ok_or(Broken)?;
    let v = be(&b[10..18]);
    (k.rate, k.channels) = ((v >> 44) as u32, (v >> 41 & 7) as u32 + 1);
    k.total = Some((v & 0xF_FFFF_FFFF) as i64).filter(|t| *t > 0);
    if k.rate == 0 { Err(Broken) } else { Ok(be(&b[2..4]) as u32) }
}

/// How many samples a packet of Opus has, of 48 000 each second.
fn opus_samples(b: &[u8]) -> i64 {
    let Some(&first) = b.first() else { return 0 };
    let c = usize::from(first >> 3);
    let one = match c {
        0..12 => [480, 960, 1920, 2880][c & 3],
        12..16 => [480, 960][c & 1],
        _ => [120, 240, 480, 960][c & 3],
    };
    one * match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => b.get(1).map_or(0, |b| i64::from(b & 63)),
    }
}

/// Three packets in one, as Matroska keeps them: how many more there are,
/// the lengths of all but the last, and then the packets.
pub fn vorbis_parts(b: &[u8]) -> Option<[&[u8]; 3]> {
    let mut at = 1;
    let mut size = || {
        let mut n = 0;
        loop {
            let v = usize::from(*b.get(at)?);
            at += 1;
            n += v;
            if v < 255 {
                return Some(n);
            }
        }
    };
    let (first, second) = (size()?, size()?);
    let (one, rest) = b.get(at..)?.split_at_checked(first)?;
    let (two, three) = rest.split_at_checked(second)?;
    (b[0] == 2).then_some([one, two, three])
}

fn join_vorbis(parts: &[Vec<u8>]) -> Bytes {
    let mut out = vec![2];
    for p in &parts[..2] {
        out.extend(std::iter::repeat_n(255, p.len() / 255));
        out.push((p.len() % 255) as u8);
    }
    parts.iter().for_each(|p| out.extend(p));
    out.into()
}

enum OggKind {
    Opus,
    Vorbis { decoder: Option<Box<Vorbis>>, last: i64 },
    Flac { block: u32, headers: usize },
}

#[derive(Default)]
struct Ogg {
    /// The one stream of the file that is played.
    stream: Option<(u64, OggKind)>,
    /// Packets that describe the sound.
    first: Vec<Vec<u8>>,
    /// The beginning of a packet that goes on in the next page; `None` if it
    /// was missed.
    part: Option<Vec<u8>>,
    /// Files cut out of something longer do not start at zero.
    base: Option<i64>,
}

struct Page<'a> {
    length: usize,
    goes_on: bool,
    is_last: bool,
    granule: i64,
    stream: u64,
    sizes: &'a [u8],
    body: &'a [u8],
}

fn page_sum(b: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let (mut c, mut n) = ((i as u32) << 24, 0);
            while n < 8 {
                c = if c >> 31 != 0 { c << 1 ^ 0x04C1_1DB7 } else { c << 1 };
                n += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    // The sum itself counts as nothing.
    let one = |c: u32, (i, b): (usize, &u8)| {
        c << 8 ^ TABLE[(c >> 24) as usize ^ usize::from(if (22..26).contains(&i) { 0 } else { *b })]
    };
    b.iter().enumerate().fold(0, one)
}

/// A page at the start of the bytes. `None` if it is none, or not all there.
fn page(b: &[u8]) -> Option<Page<'_>> {
    if !b.starts_with(b"OggS\0") {
        return None;
    }
    let sizes = b.get(27..27 + usize::from(*b.get(26)?))?;
    let body = 27 + sizes.len();
    let length = body + sizes.iter().map(|s| usize::from(*s)).sum::<usize>();
    let whole = b.get(..length)?;
    if u64::from(page_sum(whole)) != le(&b[22..26]) {
        return None;
    }
    let (goes_on, is_last) = (b[5] & 1 != 0, b[5] & 4 != 0);
    let (granule, stream) = (le(&b[6..14]) as i64, le(&b[14..18]));
    Some(Page { length, goes_on, is_last, granule, stream, sizes, body: &whole[body..] })
}

impl Ogg {
    fn samples(kind: &mut OggKind, b: &[u8]) -> i64 {
        match kind {
            OggKind::Opus => opus_samples(b),
            OggKind::Vorbis { decoder, last } => {
                let size = decoder.as_ref().and_then(|d| d.packet_blocksize(b).ok()).unwrap_or(0) as i64;
                let n = if *last == 0 { 0 } else { (*last + size) / 4 };
                *last = size;
                n
            }
            OggKind::Flac { block, .. } => flac_head(b, *block).map_or(0, |h| h.1.into()),
        }
    }

    /// All packets of a page that are complete.
    fn packets(&mut self, p: &Page) -> Vec<Vec<u8>> {
        let mut now = if p.goes_on { self.part.take() } else { Some(Vec::new()) };
        let (mut out, mut at) = (Vec::new(), 0);
        for s in p.sizes {
            let n = usize::from(*s);
            if let Some(now) = &mut now {
                now.extend_from_slice(&p.body[at..at + n]);
            }
            at += n;
            if n < 255 {
                out.extend(now.replace(Vec::new()));
            }
        }
        self.part = now.filter(|p| p.len() < MAX_PIECE);
        out
    }

    /// What is played is chosen by the first packet of each stream.
    fn choose(&mut self, stream: u64, b: &[u8], k: &mut Known) {
        let kind = if b.starts_with(b"OpusHead") && b.len() >= 19 {
            (k.rate, k.channels, k.skip) = (48_000, b[9].into(), le(&b[10..12]) as i64);
            OggKind::Opus
        } else if b.starts_with(b"\x01vorbis") && b.len() >= 30 {
            (k.rate, k.channels) = (le(&b[12..16]) as u32, b[11].into());
            OggKind::Vorbis { decoder: None, last: 0 }
        } else if b.starts_with(b"\x7FFLAC")
            && let Some(Ok(block)) = b.get(17..).map(|b| flac_known(b, k))
        {
            OggKind::Flac { block, headers: le(&[b[8], b[7]]) as usize }
        } else {
            return;
        };
        self.stream = Some((stream, kind));
    }

    /// The whole description, once all its packets are there.
    fn setup(&mut self) -> Result<Option<(Codec, Bytes)>, Broken> {
        let Some((_, kind)) = &mut self.stream else { return Ok(None) };
        let need = match kind {
            OggKind::Opus => 2,
            OggKind::Vorbis { .. } => 3,
            OggKind::Flac { headers, .. } => 1 + *headers,
        };
        if self.first.len() < need {
            return Ok(None);
        }
        Ok(Some(match kind {
            OggKind::Opus => (Codec::Opus, Bytes::copy_from_slice(&self.first[0])),
            OggKind::Vorbis { decoder, .. } => {
                *decoder = new_vorbis(&self.first[0], &self.first[1], &self.first[2]).ok().map(Box::new);
                if decoder.is_none() {
                    return Err(Broken);
                }
                (Codec::Vorbis, join_vorbis(&self.first))
            }
            OggKind::Flac { .. } => (Codec::Flac, Bytes::copy_from_slice(&self.first[0][17..51])),
        }))
    }
}

/// It gives up in its own ways on nonsense.
pub fn new_vorbis(a: &[u8], b: &[u8], c: &[u8]) -> Result<Vorbis, Broken> {
    let new = std::panic::catch_unwind(|| Vorbis::new(a, b, c).map_err(|_| Broken));
    new.unwrap_or(Err(Broken))
}

impl Reader {
    /// Tells by the first bytes what it is.
    pub fn detect(b: &[u8]) -> Option<Reader> {
        let mut at = 0;
        while let Some(n) = b.get(at..).and_then(notes) {
            at += n;
        }
        let kind = match b.get(at..).filter(|b| !b.is_empty()) {
            // Longer than what is here: nearly always this.
            None if at > 0 => Kind::Frames { is_mp3: true, table: None },
            None => return None,
            Some([b'f', b'L', b'a', b'C', ..]) => Kind::Flac { block: 0 },
            Some([b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..]) => {
                Kind::Wave { align: 1, numbers: [0; 2] }
            }
            Some([b'O', b'g', b'g', b'S', ..]) => Kind::Ogg(Ogg::default()),
            Some(b) if aac_head(b).is_some() => Kind::Frames { is_mp3: false, table: None },
            Some(b) if at > 0 || mp3_head(b).is_some() => Kind::Frames { is_mp3: true, table: None },
            Some(_) => return None,
        };
        Some(Reader {
            kind,
            known: Known::default(),
            begun: false,
            at: 0,
            buffer: BytesMut::new(),
            skip: at as u64,
            time: Some(0),
            seen: 0,
            size: None,
            ended: false,
        })
    }

    /// How long the file is; some say nothing about their length in time.
    pub fn set_size(&mut self, size: Option<u64>) {
        self.size = size;
    }

    /// The next bytes are those from `at` on.
    pub fn jump(&mut self, at: u64) {
        self.buffer.clear();
        (self.at, self.skip, self.seen, self.ended) = (at, 0, 0, false);
        self.time = None;
        if let Kind::Ogg(o) = &mut self.kind {
            o.part = None;
        }
    }

    /// There is nothing after what was pushed.
    pub fn finish(&mut self, out: &mut Vec<Part>) {
        self.ended = true;
        let _ = self.push(&[], out);
    }

    /// Whether only the end of the file tells how long it is, and what a piece
    /// from there says.
    pub fn length_at_end(&self, b: Option<&[u8]>) -> Option<i64> {
        let Kind::Ogg(o) = &self.kind else { return None };
        let Some(b) = b else { return Some(0) };
        let own = o.stream.as_ref()?.0;
        let starts = b.windows(4).enumerate().rev().filter(|(_, w)| *w == b"OggS").map(|(i, _)| i);
        let last = starts.filter_map(|i| page(&b[i..])).find(|p| p.stream == own && p.granule > 0)?;
        Some(micros(last.granule - o.base.unwrap_or(0) - self.known.skip, self.known.rate))
    }

    fn take(&mut self, n: usize) -> Bytes {
        self.at += n as u64;
        self.seen = 0;
        self.buffer.split_to(n).freeze()
    }

    fn end(&self) -> Option<u64> {
        self.known.to.or(self.size)
    }

    /// Nothing comes after what is in the buffer.
    fn is_all(&self) -> bool {
        self.ended || self.size.is_some_and(|s| self.at + self.buffer.len() as u64 >= s)
    }

    fn start(&mut self, codec: Codec, setup: Bytes, out: &mut Vec<Part>) {
        self.begun = true;
        let k = self.known;
        let size = (k.rate, k.channels);
        let track = Track { id: TRACK, codec, setup, size, shown: size, colors: Colors::default() };
        out.push(Part::Start { tracks: vec![track], duration: k.total.map(|t| micros(t, k.rate)) });
    }

    fn sample(&mut self, data: Bytes, samples: i64, out: &mut Vec<Part>) {
        let from = self.time.unwrap_or(0);
        self.time = Some(from + samples);
        let at = |t: i64| micros(t - self.known.skip, self.known.rate);
        let pts = at(from);
        out.push(Part::Sample(Sample {
            track: TRACK,
            dts: micros(from, self.known.rate),
            pts,
            duration: at(from + samples) - pts,
            key: true,
            data,
            lock: None,
        }));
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
            let more = match self.kind {
                Kind::Frames { is_mp3, .. } => self.frame(is_mp3, out),
                Kind::Flac { block } if self.begun => self.flac(block, out),
                Kind::Flac { .. } => self.flac_start(out)?,
                Kind::Wave { align, .. } if self.begun => self.wave(align, out),
                Kind::Wave { .. } => self.wave_start(out)?,
                Kind::Ogg(_) => self.ogg(out)?,
            };
            if !more {
                return if self.buffer.len() > MAX_PIECE { Err(Broken) } else { Ok(()) };
            }
        }
    }

    /// Where the first piece is of which the next one can be seen as well.
    fn find_frame(&self, head: fn(&[u8]) -> Option<Head>) -> Option<usize> {
        let b = &self.buffer[..];
        (self.seen..b.len()).find(|i| {
            let Some(h) = head(&b[*i..]) else { return false };
            match b.get(i + h.length..).filter(|b| b.len() > 5) {
                Some(next) => head(next).is_some_and(|n| n.same == h.same),
                None => self.is_all() && b.len() >= i + h.length,
            }
        })
    }

    fn frame(&mut self, is_mp3: bool, out: &mut Vec<Part>) -> bool {
        let head = if is_mp3 { mp3_head } else { aac_head };
        let (known, at) = (self.begun && self.time.is_some(), self.at);
        let h = match head(&self.buffer).filter(|_| known) {
            Some(h) if h.length <= self.buffer.len() => h,
            Some(_) => return false,
            None if self.buffer.len() < 6 => return false,
            None => {
                // Something else is in between, or the place was a guess.
                let Some(i) = self.find_frame(head) else {
                    // The last bytes may be the start of one.
                    let n = self.buffer.len().saturating_sub(8192);
                    self.take(n);
                    return false;
                };
                self.take(i);
                let Some(h) = head(&self.buffer) else { return false };
                h
            }
        };
        if !self.begun {
            (self.known.rate, self.known.channels, self.known.from) = (h.rate, h.channels, self.at);
            let summary = if is_mp3 { mp3_summary(&self.buffer[..h.length], &h, &mut self.known) } else { None };
            if self.known.total.is_none()
                && let Some(end) = self.end()
            {
                // As if all of it was like what is already here.
                let (mut samples, mut at) = (0u64, 0);
                while let Some(h) = self.buffer.get(at..).and_then(head) {
                    (samples, at) = (samples + u64::from(h.samples), at + h.length);
                }
                let all = u128::from(end.saturating_sub(self.at)) * u128::from(samples) / at.max(1) as u128;
                self.known.total = Some(all.min(1 << 50) as i64);
            }
            let setup = if is_mp3 {
                Bytes::new()
            } else {
                let b = &self.buffer;
                let rate = AAC_RATES.iter().position(|r| *r == h.rate).unwrap_or(4) as u16;
                let v = (u16::from(b[2] >> 6) + 1) << 11 | rate << 7 | (h.channels as u16) << 3;
                Bytes::copy_from_slice(&v.to_be_bytes())
            };
            self.start(if is_mp3 { Codec::Mp3 } else { Codec::Aac }, setup, out);
            if let Some(t) = summary {
                self.kind = Kind::Frames { is_mp3, table: t };
                self.take(h.length);
                self.known.from = self.at;
                return true;
            }
        }
        if self.time.is_none() {
            self.time = Some(self.time_at(at.max(self.at)));
        }
        let data = self.take(h.length).slice(h.front..);
        self.sample(data, h.samples.into(), out);
        true
    }

    /// Guesses the time from the place in the file.
    fn time_at(&self, at: u64) -> i64 {
        let k = &self.known;
        let (Some(end), Some(total)) = (self.end(), k.total) else { return 0 };
        let mut share = at.saturating_sub(k.from) as f64 / end.saturating_sub(k.from).max(1) as f64;
        if let Kind::Frames { table: Some(t), .. } = &self.kind {
            // Where each hundredth of the time begins, out of 256.
            let v = share * 256.0;
            let i = t.iter().rposition(|t| f64::from(*t) <= v).unwrap_or(0);
            let (a, b) = (f64::from(t[i]), t.get(i + 1).map_or(256.0, |t| f64::from(*t)));
            share = (i as f64 + ((v - a) / (b - a).max(0.1)).clamp(0.0, 1.0)) / 100.0;
        }
        (share.clamp(0.0, 1.0) * total as f64) as i64
    }

    fn flac_start(&mut self, out: &mut Vec<Part>) -> Result<bool, Broken> {
        let front = if self.buffer.starts_with(b"fLaC") { 4 } else { 0 };
        let Some(h) = self.buffer.get(front..front + 4) else { return Ok(false) };
        let (is_last, kind, size) = (h[0] & 0x80 != 0, h[0] & 127, be(&h[1..]) as usize);
        if kind == 0 {
            if self.buffer.len() < front + 4 + size {
                return Ok(false);
            }
            self.take(front + 4);
            let b = self.take(size);
            let block = flac_known(&b, &mut self.known)?;
            self.kind = Kind::Flac { block };
            // What else there is comes before the sound.
            self.start(Codec::Flac, b.slice(..34), out);
            self.begun = is_last;
        } else {
            self.take(front + 4);
            self.skip = size as u64;
            self.begun = is_last;
        }
        if self.known.rate == 0 { Err(Broken) } else { Ok(true) }
    }

    fn flac(&mut self, block: u32, out: &mut Vec<Part>) -> bool {
        let Some((place, samples)) = flac_head(&self.buffer, block) else {
            // Only after a jump, or when something is broken.
            let marks = self.buffer.iter().enumerate().skip(1).filter(|(_, b)| **b == 0xFF);
            let next = marks.map(|(i, _)| i).find(|i| flac_head(&self.buffer[*i..], block).is_some());
            // The longest head has sixteen bytes.
            let n = next.unwrap_or(self.buffer.len().saturating_sub(16));
            self.take(n);
            return next.is_some();
        };
        let from = self.seen.max(1);
        let marks = self.buffer.iter().enumerate().skip(from).filter(|(_, b)| **b == 0xFF);
        let is_next =
            |i: &usize| flac_head(&self.buffer[*i..], block).is_some_and(|h| h.0 == place + i64::from(samples));
        let end = match marks.map(|(i, _)| i).find(is_next) {
            Some(i) => i,
            None if self.is_all() => self.buffer.len(),
            None => {
                self.seen = self.buffer.len().saturating_sub(16);
                return false;
            }
        };
        self.time = Some(place);
        let data = self.take(end);
        self.sample(data, samples.into(), out);
        true
    }

    fn wave_start(&mut self, out: &mut Vec<Part>) -> Result<bool, Broken> {
        if self.at == 0 && self.buffer.starts_with(b"RIFF") {
            if self.buffer.len() < 12 {
                return Ok(false);
            }
            self.take(12);
        }
        let Some(h) = self.buffer.get(..8) else { return Ok(false) };
        let size = le(&h[4..]);
        if h.starts_with(b"fmt ") {
            if (self.buffer.len() as u64) < 8 + size {
                return Ok(false);
            }
            self.take(8);
            let b = self.take(size as usize);
            if b.len() < 16 {
                return Err(Broken);
            }
            let mut kind = le(&b[..2]);
            if kind == 0xFFFE {
                kind = le(b.get(24..26).ok_or(Broken)?);
            }
            (self.known.channels, self.known.rate) = (le(&b[2..4]) as u32, le(&b[4..8]) as u32);
            let bits = le(&b[14..16]);
            let known = matches!((kind, bits), (1, 8 | 16 | 24 | 32) | (3, 32 | 64) | (6 | 7, 8));
            if !known || !(1..=8).contains(&self.known.channels) || !(1..=768_000).contains(&self.known.rate) {
                return Err(Broken);
            }
            let align = bits as usize / 8 * self.known.channels as usize;
            self.kind = Kind::Wave { align, numbers: [kind as u8, bits as u8] };
            self.skip = size & 1;
        } else if h.starts_with(b"data") {
            // The description is always in front of it.
            let (true, &Kind::Wave { align, numbers }) = (self.known.rate > 0, &self.kind) else { return Err(Broken) };
            let align = align as u64;
            self.take(8);
            self.known.from = self.at;
            // Some do not know how long they are.
            let said = (size > 0 && size < 0xFFFF_FFF0).then(|| self.at + size);
            self.known.to = said.into_iter().chain(self.size).min();
            self.known.total = self.known.to.map(|to| ((to - self.at.min(to)) / align) as i64);
            self.start(Codec::Pcm, Bytes::copy_from_slice(&numbers), out);
        } else {
            self.take(8);
            self.skip = size + (size & 1);
        }
        Ok(true)
    }

    fn wave(&mut self, align: usize, out: &mut Vec<Part>) -> bool {
        let past = (self.at.saturating_sub(self.known.from) % align as u64) as usize;
        if past > 0 {
            if self.buffer.len() < align - past {
                return false;
            }
            self.take(align - past);
        }
        let left = self.known.to.map_or(u64::MAX, |to| to.saturating_sub(self.at));
        let have = left.min(self.buffer.len() as u64) as usize / align;
        let is_end = self.is_all() || left <= self.buffer.len() as u64;
        if have == 0 || have < WAVE_PIECE && !is_end {
            return false;
        }
        let n = have.min(WAVE_PIECE);
        self.time = Some((self.at.saturating_sub(self.known.from) / align as u64) as i64);
        let data = self.take(n * align);
        self.sample(data, n as i64, out);
        true
    }

    fn ogg(&mut self, out: &mut Vec<Part>) -> Result<bool, Broken> {
        let b = &self.buffer[..];
        let Some(p) = page(b) else {
            // No page is longer than this.
            let is_short = b.len() < 65_307 && !self.is_all();
            if is_short && b"OggS\0".starts_with(&b[..b.len().min(5)]) {
                return Ok(false);
            }
            let next = b.windows(5).skip(1).position(|w| w == b"OggS\0").map(|i| i + 1);
            let n = next.unwrap_or(b.len().saturating_sub(4));
            self.take(n);
            return Ok(next.is_some());
        };
        let Kind::Ogg(o) = &mut self.kind else { return Err(Broken) };
        let (length, granule, is_last) = (p.length, p.granule, p.is_last);
        if o.stream.as_ref().is_some_and(|s| s.0 != p.stream) {
            self.take(length);
            return Ok(true);
        }
        let mut packets = o.packets(&p);
        if o.stream.is_none() {
            let Some(first) = packets.first() else { return Err(Broken) };
            o.choose(p.stream, first, &mut self.known);
            if o.stream.is_none() {
                // Pictures, for example.
                o.part = None;
                self.take(length);
                return Ok(true);
            }
        }
        if !self.begun {
            // The description ends where a page ends.
            o.first.append(&mut packets);
            if o.first.iter().map(Vec::len).sum::<usize>() > MAX_PIECE || o.first.len() > 1000 {
                return Err(Broken);
            }
            let ready = o.setup()?;
            self.take(length);
            if let Some((codec, setup)) = ready {
                self.time = None;
                self.start(codec, setup, out);
            }
            return Ok(true);
        }
        let Some((_, kind)) = &mut o.stream else { return Err(Broken) };
        if let (OggKind::Vorbis { last, .. }, None) = (&mut *kind, self.time) {
            *last = 0;
        }
        let samples: Vec<i64> = packets.iter().map(|b| Ogg::samples(kind, b)).collect();
        let all: i64 = samples.iter().sum();
        if self.time.is_none() && !packets.is_empty() {
            // A page only says when it ends, and the last one is cut.
            let from = if granule < 0 || is_last && o.base.is_none() { 0 } else { granule.saturating_sub(all) };
            let base = *o.base.get_or_insert(from.max(0));
            self.time = Some(from.min(1 << 50) - base);
        }
        let base = o.base.unwrap_or(0);
        self.take(length);
        for (b, n) in packets.into_iter().zip(samples) {
            self.sample(b.into(), n, out);
        }
        // Small mistakes must not add up.
        if granule >= 0 && !is_last && self.time.is_some() {
            self.time = Some(granule.min(1 << 50) - base);
        }
        Ok(true)
    }
}
