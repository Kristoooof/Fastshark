//! Films taken apart, and made, by the graphics card, if there is a way to it.
//! Everything else, and whatever goes wrong there, is left to our own decoders.

use super::codec::{NalText, Picture, VideoDecoder};
use super::encode::{Packet, Planes};
use super::h265::H265;
use super::{Broken, Codec, Sample, Track};
use std::sync::{Mutex, OnceLock, PoisonError};

/// A decoder that somebody else has.
pub trait Machine: Send {
    /// Takes a sample with its time. Pictures come in the order in which they
    /// are shown, maybe only some samples later.
    fn decode(&mut self, pts: i64, data: Vec<u8>, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken>;
    /// Whatever has not come yet.
    fn finish(&mut self, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken>;
    /// Forgets everything before.
    fn reset(&mut self);
}

type Open = dyn Fn(Codec, (u32, u32)) -> Option<Box<dyn Machine>> + Send + Sync;

/// Set once at the start, if there is any.
pub static MACHINES: OnceLock<Box<Open>> = OnceLock::new();

/// Small films are not worth the way.
const ENOUGH: u32 = 640 * 480;

enum Inner {
    Own(Box<VideoDecoder>),
    Hard { machine: Box<dyn Machine>, text: Option<NalText>, head: Option<bytes::Bytes>, track: Track, own: bool },
}

/// Either of both.
pub struct Decoder(Inner);

impl Decoder {
    pub fn new(t: &Track, may_be_hard: bool) -> Result<Decoder, Broken> {
        let pays = t.size.0.saturating_mul(t.size.1) > ENOUGH;
        let machines = MACHINES.get().filter(|_| may_be_hard && pays);
        if let Some(machine) = machines.and_then(|open| open(t.codec, t.size)) {
            return Decoder::with(machine, t, false);
        }
        if t.codec == Codec::H265 {
            return Decoder::with(Box::<H265>::default(), t, true);
        }
        VideoDecoder::new(t).map(|d| Decoder(Inner::Own(Box::new(d))))
    }

    fn with(machine: Box<dyn Machine>, t: &Track, own: bool) -> Result<Decoder, Broken> {
        let text = match t.codec {
            Codec::H264 => Some(NalText::new(&t.setup)?),
            Codec::H265 => Some(NalText::h265(&t.setup)?),
            _ => None,
        };
        let head = (t.codec == Codec::Av1).then(|| t.setup.clone());
        Ok(Decoder(Inner::Hard { machine, text, head, track: t.clone(), own }))
    }

    /// Whether pictures come in the order in which they are shown, and maybe
    /// later than their samples.
    pub fn is_late(&self) -> bool {
        matches!(self.0, Inner::Hard { .. })
    }

    /// Whether our own decoder could do it as well.
    pub fn is_foreign(&self) -> bool {
        matches!(self.0, Inner::Hard { own: false, .. })
    }

    /// The pictures that are ready now, with their times.
    pub fn decode(&mut self, s: &Sample) -> Result<Vec<(i64, Picture)>, Broken> {
        match &mut self.0 {
            Inner::Own(d) => Ok(d.decode(s)?.map(|p| (s.pts, p)).into_iter().collect()),
            Inner::Hard { machine, text, head, track, .. } => {
                let data = match text {
                    Some(t) => t.whole(&s.data)?.to_vec(),
                    None => [&head.take().unwrap_or_default()[..], &s.data[..]].concat(),
                };
                let mut out = Vec::new();
                machine.decode(s.pts, data, &mut out)?;
                out.iter_mut().for_each(|p| p.1.colors = track.colors);
                Ok(out)
            }
        }
    }

    pub fn finish(&mut self) -> Result<Vec<(i64, Picture)>, Broken> {
        let mut out = Vec::new();
        if let Inner::Hard { machine, track, .. } = &mut self.0 {
            machine.finish(&mut out)?;
            out.iter_mut().for_each(|p| p.1.colors = track.colors);
        }
        Ok(out)
    }

    /// Forgets everything before; the next sample has to be a key.
    pub fn reset(&mut self) {
        match &mut self.0 {
            Inner::Own(d) => d.reset(),
            Inner::Hard { machine, text, head, track, .. } => {
                machine.reset();
                text.iter_mut().for_each(NalText::restart);
                *head = (track.codec == Codec::Av1).then(|| track.setup.clone());
            }
        }
    }

    pub fn recycle(&mut self, p: Picture) {
        if let Inner::Own(d) = &mut self.0 {
            d.recycle(p);
        }
    }
}

/// What an encoder is wanted for.
#[derive(Clone, Copy, Debug)]
pub struct Wish {
    pub codec: Codec,
    pub size: (u32, u32),
    /// Per second.
    pub bits: u32,
    pub pictures: u32,
}

/// An encoder that somebody else has. Packets may come some pictures later.
pub trait Coder: Send {
    fn encode(&mut self, pts: i64, p: &Planes, key: bool) -> Result<Vec<Packet>, Broken>;
    fn finish(&mut self) -> Result<Vec<Packet>, Broken>;
}

type OpenCoder = dyn Fn(Wish) -> Option<Box<dyn Coder>> + Send + Sync;

pub static CODERS: OnceLock<Box<OpenCoder>> = OnceLock::new();

/// Whether there is an encoder. Finding out takes a moment the first time.
pub fn can_encode(codec: Codec) -> bool {
    static KNOWN: Known = Mutex::new(Vec::new());
    let Some(open) = CODERS.get() else { return false };
    remember(&KNOWN, codec, || open(Wish { codec, size: (1280, 720), bits: 2_500_000, pictures: 30 }).is_some())
}

/// The same for a decoder. Older ones only know films up to some size.
pub fn can_decode(codec: Codec, is_large: bool) -> bool {
    static USUAL: Known = Mutex::new(Vec::new());
    static LARGE: Known = Mutex::new(Vec::new());
    let Some(open) = MACHINES.get() else { return false };
    let (known, size) = if is_large { (&LARGE, (3840, 2160)) } else { (&USUAL, (1920, 1080)) };
    remember(known, codec, || open(codec, size).is_some())
}

type Known = Mutex<Vec<(Codec, bool)>>;

fn remember(known: &Known, codec: Codec, find: impl Fn() -> bool) -> bool {
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(k) = known.iter().find(|k| k.0 == codec) {
        return k.1;
    }
    let yes = find();
    known.push((codec, yes));
    yes
}

/// Turns what an encoder of H.264 writes, with a mark before each part, into
/// what files have: a length before each. Settings stand apart, in the form of
/// an `avcC` box, if there are any.
pub fn from_marks(b: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let marks: Vec<usize> = (0..b.len().saturating_sub(2)).filter(|i| b[*i..*i + 3] == [0, 0, 1]).collect();
    let (mut data, mut all, mut pictures) = (Vec::with_capacity(b.len()), Vec::new(), Vec::new());
    for (i, at) in marks.iter().enumerate() {
        let mut part = &b[at + 3..marks.get(i + 1).copied().unwrap_or(b.len())];
        while let [rest @ .., 0] = part {
            part = rest;
        }
        match part.first().map(|k| k & 31) {
            Some(7) => all.push(part),
            Some(8) => pictures.push(part),
            // What only marks the beginning, or fills.
            None | Some(9 | 12) => {}
            _ => {
                data.extend((part.len() as u32).to_be_bytes());
                data.extend(part);
            }
        }
    }
    let mut setup = Vec::new();
    if let (Some([_, profile, limits, level, ..]), false) = (all.first().copied(), pictures.is_empty()) {
        setup.extend([1, *profile, *limits, *level, 0xFF, 0xE0 | all.len().min(31) as u8]);
        let list = |l: &[&[u8]], out: &mut Vec<u8>| {
            for p in l {
                out.extend((p.len() as u16).to_be_bytes());
                out.extend(*p);
            }
        };
        list(&all[..all.len().min(31)], &mut setup);
        setup.push(pictures.len().min(255) as u8);
        list(&pictures[..pictures.len().min(255)], &mut setup);
    }
    (data, setup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_lengths() {
        let b =
            [&[0, 0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 77, 0, 31, 5][..], &[0, 0, 0, 1, 0x68, 1, 2, 0, 0, 1, 0x65, 9, 0]]
                .concat();
        let (data, setup) = from_marks(&b);
        assert_eq!(data, [0, 0, 0, 2, 0x65, 9]);
        assert_eq!(setup, [1, 77, 0, 31, 0xFF, 0xE1, 0, 5, 0x67, 77, 0, 31, 5, 1, 0, 3, 0x68, 1, 2]);
        // And back again.
        let mut t = NalText::new(&setup).expect("good settings");
        let whole = t.whole(&data).expect("a sample").to_vec();
        assert_eq!(from_marks(&whole), (data, setup));
        assert_eq!(from_marks(&[0, 0, 1]), Default::default());
        assert_eq!(from_marks(&[7; 9]), Default::default());
    }
}
