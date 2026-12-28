//! Films taken apart by the graphics card, if there is a way to it. Everything
//! else, and whatever goes wrong there, is left to our own decoders.

use super::codec::{H264Text, Picture, VideoDecoder};
use super::{Broken, Codec, Sample, Track};
use std::sync::OnceLock;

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
    Hard { machine: Box<dyn Machine>, text: Option<H264Text>, head: Option<bytes::Bytes>, track: Track },
}

/// Either of both.
pub struct Decoder(Inner);

impl Decoder {
    pub fn new(t: &Track, may_be_hard: bool) -> Result<Decoder, Broken> {
        let pays = t.size.0.saturating_mul(t.size.1) > ENOUGH;
        let machines = MACHINES.get().filter(|_| may_be_hard && pays);
        if let Some(machine) = machines.and_then(|open| open(t.codec, t.size)) {
            let text = (t.codec == Codec::H264).then(|| H264Text::new(&t.setup)).transpose()?;
            let head = (t.codec == Codec::Av1).then(|| t.setup.clone());
            return Ok(Decoder(Inner::Hard { machine, text, head, track: t.clone() }));
        }
        VideoDecoder::new(t).map(|d| Decoder(Inner::Own(Box::new(d))))
    }

    pub fn is_hard(&self) -> bool {
        matches!(self.0, Inner::Hard { .. })
    }

    /// The pictures that are ready now, with their times.
    pub fn decode(&mut self, s: &Sample) -> Result<Vec<(i64, Picture)>, Broken> {
        match &mut self.0 {
            Inner::Own(d) => Ok(d.decode(s)?.map(|p| (s.pts, p)).into_iter().collect()),
            Inner::Hard { machine, text, head, track } => {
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
            Inner::Hard { machine, text, head, track } => {
                machine.reset();
                text.iter_mut().for_each(H264Text::restart);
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
