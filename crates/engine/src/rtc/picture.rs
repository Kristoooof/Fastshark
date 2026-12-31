//! Pictures of a call: each way has a thread of its own that turns them into
//! packets or back.

use crate::media::codec::{NalText, Picture, VideoDecoder};
use crate::media::encode::{Planes, VideoEncoder};
use crate::media::hard::{self, Coder, Wish};
use crate::media::{Broken, Codec, Colors, Sample, Track};
use crate::script::codecs::with_lengths;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// Pictures that may wait for a decoder before it has to start again.
const MAX_BEHIND: usize = 45;
/// Longest time without a picture for somebody who has asked for a whole one.
const PATIENCE: Duration = Duration::from_millis(100);

pub struct Shot {
    pub planes: Planes,
    pub at: Instant,
}

/// From the encoder.
pub struct Made {
    pub at: Instant,
    pub key: bool,
    pub size: (usize, usize),
    pub data: Vec<u8>,
}

/// Makes packets out of pictures.
pub struct Maker {
    send: Sender<Shot>,
    pub about: Arc<Aims>,
}

/// What an encoder shall reach, and how busy it is.
#[derive(Debug)]
pub struct Aims {
    /// Per second.
    pub bits: AtomicU32,
    /// The size is divided by so many hundredths, at least.
    pub less: AtomicU32,
    pub key: AtomicBool,
    pub waiting: AtomicUsize,
    /// Pixels of the pictures that come in.
    pub pixels: AtomicUsize,
    /// There is no room on the line for this size at the moment.
    pub rests: AtomicBool,
    /// One of several sizes, which stays the same whatever the line can carry.
    pub fixed: AtomicBool,
}

impl Aims {
    pub fn new(bits: u32) -> Arc<Aims> {
        Arc::new(Aims {
            bits: AtomicU32::new(bits),
            less: AtomicU32::new(100),
            key: AtomicBool::new(true),
            waiting: AtomicUsize::new(0),
            pixels: AtomicUsize::new(0),
            rests: AtomicBool::new(false),
            fixed: AtomicBool::new(false),
        })
    }
}

enum Tool {
    Vp8(Box<vp8_encoder::Encoder>),
    Vp9(Box<VideoEncoder>, u32, Instant),
    /// The settings go in front of each whole picture.
    Hard(Box<dyn Coder>, Option<NalText>, u32, Instant),
}

impl Tool {
    fn new(codec: Codec, (w, h): (usize, usize), bits: u32) -> Result<Tool, Broken> {
        Ok(match codec {
            Codec::Vp8 => {
                let c = vp8_encoder::EncoderConfig::new(w as u32, h as u32, 30, bits);
                Tool::Vp8(Box::new(vp8_encoder::Encoder::new(c).map_err(|_| Broken)?))
            }
            Codec::Vp9 => Tool::Vp9(Box::new(VideoEncoder::new(bits.into(), 30.0, true)?), bits, Instant::now()),
            Codec::H264 => {
                let wish = Wish { codec, size: (w as u32, h as u32), bits, pictures: 30 };
                let coder = hard::CODERS.get().and_then(|open| open(wish)).ok_or(Broken)?;
                Tool::Hard(coder, None, bits, Instant::now())
            }
            _ => return Err(Broken),
        })
    }

    /// Whether another one is needed for so many bits. Those that cannot change
    /// begin again with a whole picture, so not too often.
    fn is_off(&self, bits: u32) -> bool {
        let (Tool::Vp9(_, own, since) | Tool::Hard(_, _, own, since)) = self else { return false };
        (bits > own / 2 * 3 || bits < own / 3 * 2) && since.elapsed() > Duration::from_secs(5)
    }

    fn encode(&mut self, s: &Shot, p: &Planes, key: bool, bits: u32) -> Result<Vec<Made>, Broken> {
        let size = (p.width, p.height);
        let made = |key, data| Made { at: s.at, key, size, data };
        match self {
            Tool::Vp8(e) => {
                e.set_rates(bits, 30);
                let picture =
                    vp8_encoder::Picture::from_i420(&p.data, p.width as u32, p.height as u32).ok_or(Broken)?;
                let one = e.encode(&picture, key).map_err(|_| Broken)?;
                Ok(one.map(|f| made(f.keyframe, f.data)).into_iter().collect())
            }
            Tool::Vp9(e, ..) => Ok(e.encode(0, p, key)?.into_iter().map(|p| made(p.key, p.data)).collect()),
            Tool::Hard(c, settings, ..) => {
                let mut out = Vec::new();
                for p in c.encode(0, p, key)? {
                    if !p.setup.is_empty() {
                        *settings = Some(NalText::new(&p.setup)?);
                    }
                    let text = settings.as_mut().ok_or(Broken)?;
                    if p.key {
                        text.restart();
                    }
                    out.push(made(p.key, text.whole(&p.data)?.to_vec()));
                }
                Ok(out)
            }
        }
    }
}

/// How large pictures may be with so many bits per second.
fn most_pixels(bits: u32) -> usize {
    match bits {
        0..150_000 => 320 * 180,
        150_000..450_000 => 640 * 360,
        450_000..900_000 => 960 * 540,
        900_000..2_500_000 => 1280 * 720,
        _ => 1920 * 1080,
    }
}

/// The same picture in another size.
pub fn smaller(p: &Planes, (w, h): (usize, usize)) -> Option<Planes> {
    let picture = vp8_encoder::Picture::from_i420(&p.data, p.width as u32, p.height as u32)?;
    let mut data = Vec::new();
    vp8_encoder::scale_i420(&picture, w as u32, h as u32, &mut data);
    Some(Planes { width: w, height: h, data })
}

impl Maker {
    /// `tell` gets nothing if the encoder has failed.
    pub fn new(codec: Codec, bits: u32, tell: impl Fn(Option<Made>) -> bool + Send + 'static) -> Option<Maker> {
        let (send, jobs) = channel();
        let about = Aims::new(bits);
        let aims = about.clone();
        let run = move || {
            if make(codec, &jobs, &aims, &tell).is_err() {
                tell(None);
            }
        };
        std::thread::Builder::new().name("call-out".into()).stack_size(4 << 20).spawn(run).ok()?;
        Some(Maker { send, about })
    }

    /// Whether there is no time for this one.
    pub fn is_busy(aims: &Aims) -> bool {
        aims.waiting.load(Ordering::Relaxed) >= 2 || aims.rests.load(Ordering::Relaxed)
    }

    pub fn put(&self, s: Shot) {
        self.about.waiting.fetch_add(1, Ordering::Relaxed);
        self.about.pixels.store(s.planes.width * s.planes.height, Ordering::Relaxed);
        let _ = self.send.send(s);
    }
}

fn make(codec: Codec, jobs: &Receiver<Shot>, aims: &Aims, tell: &dyn Fn(Option<Made>) -> bool) -> Result<(), Broken> {
    let mut tool: Option<(Tool, (usize, usize))> = None;
    let (mut last, mut most): (Option<Shot>, usize) = (None, 0);
    loop {
        let shot = match jobs.recv_timeout(PATIENCE) {
            Ok(s) => {
                aims.waiting.fetch_sub(1, Ordering::Relaxed);
                Some(s)
            }
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let is_new = shot.is_some();
        if let Some(s) = shot {
            last = Some(s);
        } else if let Some(s) = &mut last {
            s.at = Instant::now();
        }
        // Without a new picture the last one has to do, if somebody waits.
        let Some(s) = last.as_ref().filter(|_| is_new || aims.key.load(Ordering::Relaxed)) else { continue };
        let bits = aims.bits.load(Ordering::Relaxed).clamp(30_000, 20_000_000);
        // Not back and forth between two sizes.
        let allowed = if aims.fixed.load(Ordering::Relaxed) { usize::MAX } else { most_pixels(bits) };
        if allowed < most || allowed == usize::MAX || most_pixels(bits / 5 * 4) > most {
            most = allowed;
        }
        let (w, h) = (s.planes.width, s.planes.height);
        let k = (w as f64 * h as f64 / most as f64).sqrt().max(f64::from(aims.less.load(Ordering::Relaxed)) / 100.0);
        let part = |v: usize| if k <= 1.0 { v & !1 } else { ((v as f64 / k / 2.0).round() as usize * 2).max(2) };
        let size = (part(w).max(2), part(h).max(2));
        let other;
        let planes = if size == (w, h) {
            &s.planes
        } else {
            let Some(p) = smaller(&s.planes, size) else { continue };
            other = p;
            &other
        };
        let fits = tool.as_ref().is_some_and(|t| t.1 == size && !t.0.is_off(bits));
        if !fits {
            tool = Some((Tool::new(codec, size, bits)?, size));
        }
        let Some((t, _)) = &mut tool else { continue };
        let key = aims.key.swap(false, Ordering::Relaxed) || !fits;
        for m in t.encode(s, planes, key, bits)? {
            if !tell(Some(m)) {
                return Ok(());
            }
        }
    }
}

/// A picture as it came.
pub struct Coded {
    pub key: bool,
    /// Whether nothing is missing in front of it.
    pub whole: bool,
    /// What the numbers mean, if the other side has said it.
    pub colors: Option<Colors>,
    pub data: Arc<[u8]>,
}

pub enum Seen {
    Picture(Box<Picture>),
    /// Without a whole picture it cannot go on.
    Lost,
}

/// Makes pictures out of packets.
pub struct Viewer {
    send: Sender<Coded>,
    behind: Arc<AtomicUsize>,
}

impl Viewer {
    pub fn new(codec: Codec, tell: impl Fn(Seen) -> bool + Send + 'static) -> Option<Viewer> {
        let (send, jobs) = channel();
        let behind = Arc::new(AtomicUsize::new(0));
        let waiting = behind.clone();
        let run = move || view(codec, &jobs, &waiting, &tell);
        std::thread::Builder::new().name("call-in".into()).stack_size(4 << 20).spawn(run).ok()?;
        Some(Viewer { send, behind })
    }

    pub fn put(&self, c: Coded) {
        self.behind.fetch_add(1, Ordering::Relaxed);
        let _ = self.send.send(c);
    }
}

fn view(codec: Codec, jobs: &Receiver<Coded>, waiting: &AtomicUsize, tell: &dyn Fn(Seen) -> bool) {
    let track =
        Track { id: 1, codec, setup: Default::default(), size: (0, 0), shown: (0, 0), colors: Colors::default() };
    let mut decoder: Option<VideoDecoder> = None;
    let mut asked: Option<Instant> = None;
    let mut colors: Option<Colors> = None;
    while let Ok(c) = jobs.recv() {
        let behind = waiting.fetch_sub(1, Ordering::Relaxed);
        colors = c.colors.or(colors);
        if !c.whole && !c.key || behind > MAX_BEHIND {
            decoder = None;
        }
        if c.key && decoder.is_none() {
            decoder = VideoDecoder::new(&track).ok();
        }
        let got = decoder.as_mut().map(|d| {
            let data = if codec == Codec::H264 { with_lengths(&c.data) } else { c.data.to_vec() };
            d.decode(&Sample { track: 1, dts: 0, pts: 0, duration: 0, key: c.key, data: data.into(), lock: None })
        });
        match got {
            Some(Ok(None)) => {}
            Some(Ok(Some(mut p))) => {
                asked = None;
                // Without a word it is what our own encoders write.
                let usual = Colors { matrix: Some(6), transfer: Some(13), full: false };
                if p.colors.matrix.is_none() || colors.is_some() {
                    p.colors = colors.unwrap_or(usual);
                }
                if !tell(Seen::Picture(Box::new(p))) {
                    return;
                }
            }
            None | Some(Err(_)) => {
                decoder = None;
                // Asking takes a moment, so not with each packet.
                if asked.is_none_or(|a| a.elapsed() > Duration::from_millis(500)) {
                    asked = Some(Instant::now());
                    if !tell(Seen::Lost) {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for codec in [Codec::Vp8, Codec::Vp9] {
            let (tx, made) = channel();
            let m = Maker::new(codec, 400_000, move |m| tx.send(m).is_ok()).expect("a thread");
            let (tx, seen) = channel();
            let v = Viewer::new(codec, move |s| tx.send(s).is_ok()).expect("a thread");
            let (w, h) = (1280, 720);
            let mut sizes = Vec::new();
            for i in 0..6 {
                let color = [40 * i as u8, 90, 200, 255];
                let planes = Planes::from_rgba(&color.repeat(w * h), w, h).expect("planes");
                let bright = planes.data[0];
                m.put(Shot { planes, at: Instant::now() });
                let p = made.recv_timeout(Duration::from_secs(20)).expect("a packet").expect("no failure");
                assert_eq!(p.key, i == 0, "{codec:?} {i}");
                sizes.push(p.size);
                // One is lost: the next one cannot be used.
                if i == 3 {
                    continue;
                }
                v.put(Coded { key: p.key, whole: i != 4, colors: None, data: p.data.into() });
                match seen.recv_timeout(Duration::from_secs(20)).expect("an answer") {
                    Seen::Picture(p) => assert!(i < 4 && p.planes[0][0].abs_diff(bright) < 12, "{codec:?} {i}"),
                    Seen::Lost => assert_eq!(i, 4, "{codec:?}"),
                }
                if i == 4 {
                    break;
                }
            }
            assert!(sizes.iter().all(|s| *s == (640, 360)), "{sizes:?}");
            // Somebody asks for a whole one, and nothing moves.
            m.about.key.store(true, Ordering::Relaxed);
            assert!(made.recv_timeout(Duration::from_secs(20)).expect("a packet").expect("no failure").key);
        }
    }

    #[test]
    fn nonsense() {
        for codec in [Codec::Vp8, Codec::Vp9, Codec::H264, Codec::Av1] {
            let (tx, seen) = channel();
            let v = Viewer::new(codec, move |s| tx.send(matches!(s, Seen::Lost)).is_ok()).expect("a thread");
            for i in 0..20u8 {
                v.put(Coded {
                    key: i % 3 == 0,
                    whole: true,
                    colors: None,
                    data: vec![i.wrapping_mul(91); usize::from(i)].into(),
                });
            }
            drop(v);
            assert!(seen.iter().count() < 20);
        }
    }
}
