//! The other way round: pictures and sound that scripts make become VP9 and
//! Opus.

use super::codec::{MAX_PIXELS, Picture, careful};
use super::sound::{Frame, Resampler};
use super::{Broken, Colors};
use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder, RateControl};
use rusty_vp9::{Vp9Encoder, Vp9EncoderConfig};

/// A piece that can be decoded.
#[derive(Debug)]
pub struct Packet {
    pub pts: i64,
    pub key: bool,
    pub data: Vec<u8>,
    /// What a decoder needs before, if that is new and does not lie in the data.
    pub setup: Vec<u8>,
}

/// Rows without anything between them, one plane after the other: brightness,
/// and both colours with half the size.
pub struct Planes {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Planes {
    /// Bytes of the planes of a picture with this size.
    pub fn size(width: usize, height: usize) -> usize {
        width * height + 2 * width.div_ceil(2) * height.div_ceil(2)
    }

    /// From red, green, blue and what covers, with the numbers of BT.601: that
    /// is what the encoder says about its pictures.
    pub fn from_rgba(rgba: &[u8], width: usize, height: usize) -> Option<Planes> {
        if width * height == 0 || width * height > MAX_PIXELS || rgba.len() < width * height * 4 {
            return None;
        }
        let pixels = rgba.as_chunks::<4>().0;
        Some(Planes::made(width, height, |i| [pixels[i][0], pixels[i][1], pixels[i][2]].map(i32::from)))
    }

    /// The same from the pixels of a canvas. Where nothing is, it is black.
    pub fn from_pixels(pixels: &[u32], width: usize, height: usize) -> Option<Planes> {
        if width * height == 0 || width * height > MAX_PIXELS || pixels.len() < width * height {
            return None;
        }
        Some(Planes::made(width, height, |i| [16, 8, 0].map(|k| (pixels[i] >> k & 255) as i32)))
    }

    fn made(width: usize, height: usize, pixel: impl Fn(usize) -> [i32; 3]) -> Planes {
        let at = |x: usize, y: usize| pixel(y.min(height - 1) * width + x.min(width - 1));
        let mut data = Vec::with_capacity(Planes::size(width, height));
        data.extend((0..width * height).map(|i| {
            let [r, g, b] = pixel(i);
            ((66 * r + 129 * g + 25 * b + 128 + (16 << 8)) >> 8) as u8
        }));
        for k in [[-38, -74, 112], [112, -94, -18]] {
            for y in 0..height.div_ceil(2) {
                for x in 0..width.div_ceil(2) {
                    // The mean of the four pixels that share a colour.
                    let four = [at(2 * x, 2 * y), at(2 * x + 1, 2 * y), at(2 * x, 2 * y + 1), at(2 * x + 1, 2 * y + 1)];
                    let sum: i32 = four.iter().map(|p| k[0] * p[0] + k[1] * p[1] + k[2] * p[2]).sum();
                    data.push(((sum / 4 + 128 + (128 << 8)) >> 8).clamp(0, 255) as u8);
                }
            }
        }
        Planes { width, height, data }
    }

    /// For the page.
    pub fn picture(self) -> Option<Picture> {
        let (w, h) = (self.width, self.height);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        if w * h == 0 || w * h > MAX_PIXELS || self.data.len() < Planes::size(w, h) {
            return None;
        }
        let (y, rest) = self.data.split_at(w * h);
        let (u, v) = rest.split_at(cw * ch);
        let planes = [y.to_vec(), u.to_vec(), v[..cw * ch].to_vec()];
        let colors = Colors { matrix: Some(6), transfer: Some(13), full: false };
        Some(Picture { width: w, height: h, planes, strides: [w, cw, cw], shared: (1, 1), colors })
    }
}

pub struct VideoEncoder {
    inner: Vp9Encoder,
    config: Vp9EncoderConfig,
}

impl VideoEncoder {
    /// Bits and pictures per second. `quick`: somebody waits for it.
    pub fn new(bitrate: f64, rate: f64, quick: bool) -> Result<VideoEncoder, Broken> {
        let config = Vp9EncoderConfig {
            bitrate_bps: Some(bitrate.clamp(10_000.0, 1e8)),
            fps: Some(rate.clamp(1.0, 240.0)),
            speed: Some(if quick { 6 } else { 4 }),
            keyframe_interval: Some(100),
            ..Vp9EncoderConfig::default()
        };
        let mut new = VideoEncoder { inner: Vp9Encoder::default(), config };
        new.restart()?;
        Ok(new)
    }

    fn restart(&mut self) -> Result<(), Broken> {
        self.inner = Vp9Encoder::default();
        self.inner.configure(&self.config).map_err(|_| Broken)
    }

    /// `key`: this one must not need those before it.
    pub fn encode(&mut self, pts: i64, p: &Planes, key: bool) -> Result<Vec<Packet>, Broken> {
        let (w, h) = (p.width, p.height);
        if w * h == 0 || w * h > MAX_PIXELS || p.data.len() < Planes::size(w, h) {
            return Err(Broken);
        }
        if key {
            self.restart()?;
        }
        careful(|| {
            let (y, rest) = p.data.split_at(w * h);
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let (u, v) = rest.split_at(cw * ch);
            self.inner.push_frame([y, u, v], [w, cw, cw], w as u32, h as u32).map_err(|_| Broken)?;
            let mut out = Vec::new();
            while let Ok(d) = self.inner.next_packet() {
                out.push(Packet { pts, key: d.keyframe, data: d.data, setup: Vec::new() });
            }
            Ok(out)
        })
    }
}

const RATE: usize = 48_000;
/// Frames in a packet: 20 ms.
const FRAMES: usize = RATE / 50;

pub struct AudioEncoder {
    inner: Box<OpusEncoder>,
    channels: usize,
    other: Resampler,
    waiting: Vec<Frame>,
    /// When the next packet begins; nothing before the first sound.
    pts: Option<i64>,
}

impl AudioEncoder {
    pub fn new(rate: u32, channels: usize, bitrate: f64) -> Result<AudioEncoder, Broken> {
        if !(1..=2).contains(&channels) || !(3000..=384_000).contains(&rate) {
            return Err(Broken);
        }
        let mut inner = OpusEncoder::new(RATE as i32, channels, Application::Audio).map_err(|_| Broken)?;
        let bitrate = if bitrate.is_finite() { bitrate } else { 128_000.0 };
        inner.bitrate_bps = bitrate.clamp(6000.0, 510_000.0) as i32;
        inner.rate_control = RateControl::Vbr;
        let other = Resampler::new(rate, RATE as u32);
        Ok(AudioEncoder { inner: Box::new(inner), channels, other, waiting: Vec::new(), pts: None })
    }

    /// Frames that whoever plays it has to leave out at the beginning.
    pub fn delay(&self) -> usize {
        self.inner.lookahead()
    }

    pub fn encode(&mut self, pts: i64, sound: &[Frame]) -> Result<Vec<Packet>, Broken> {
        self.pts.get_or_insert(pts);
        self.other.push(sound, &mut self.waiting);
        self.packets()
    }

    /// What is left becomes a packet as well, with silence at its end.
    pub fn finish(&mut self) -> Result<Vec<Packet>, Broken> {
        if !self.waiting.is_empty() {
            self.waiting.resize(self.waiting.len().next_multiple_of(FRAMES), [0.0; 2]);
        }
        let out = self.packets();
        self.pts = None;
        out
    }

    fn packets(&mut self) -> Result<Vec<Packet>, Broken> {
        let mut out = Vec::new();
        while self.waiting.len() >= FRAMES {
            let frames = self.waiting.drain(..FRAMES);
            let numbers: Vec<f32> =
                if self.channels == 2 { frames.flatten().collect() } else { frames.map(|f| f[0]).collect() };
            let numbers: Vec<f32> = numbers.into_iter().map(|v| if v.is_finite() { v } else { 0.0 }).collect();
            let mut data = vec![0; MAX_PACKET_BYTES];
            let n = careful(|| self.inner.encode(&numbers, FRAMES, &mut data).map_err(|_| Broken))?;
            data.truncate(n);
            let pts = self.pts.unwrap_or(0);
            self.pts = Some(pts + 20_000);
            out.push(Packet { pts, key: true, data, setup: Vec::new() });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::codec::{AudioDecoder, VideoDecoder};
    use crate::media::{Codec, Sample, Track};

    fn track(codec: Codec) -> Track {
        Track { id: 1, codec, setup: Default::default(), size: (48_000, 2), shown: (1, 1), colors: Default::default() }
    }

    fn sample(p: Packet) -> Sample {
        Sample { track: 1, dts: p.pts, pts: p.pts, duration: 0, key: p.key, data: p.data.into(), lock: None }
    }

    /// What was put in comes out again, nearly.
    #[test]
    fn pictures_there_and_back() {
        let (w, h) = (67, 45);
        let mut e = VideoEncoder::new(2e6, 30.0, true).expect("encoder");
        let mut d = VideoDecoder::new(&Track { size: (w as u32, h as u32), ..track(Codec::Vp9) }).expect("decoder");
        for i in 0..6 {
            let color = [40 * i as u8, 200 - 30 * i as u8, 90, 255];
            let p = Planes::from_rgba(&color.repeat(w * h), w, h).expect("planes");
            let all = e.encode(i * 1000, &p, i == 4).expect("packets");
            assert_eq!((all.len(), all[0].pts, all[0].key), (1, i * 1000, i == 0 || i == 4));
            for s in all.into_iter().map(sample) {
                let got = d.decode(&s).expect("decoded").expect("a picture");
                assert_eq!((got.width, got.height), (w, h));
                assert!(got.planes[0][0].abs_diff(p.data[0]) < 4, "{i}: {} {}", got.planes[0][0], p.data[0]);
                assert!(got.planes[1][0].abs_diff(p.data[w * h]) < 4);
            }
        }
        assert!(e.encode(0, &Planes { width: 9, height: 9, data: vec![0; 5] }, false).is_err());
        assert!(Planes::from_rgba(&[0; 7], 2, 2).is_none());
    }

    #[test]
    fn sound_there_and_back() {
        for (rate, channels) in [(48_000, 2), (44_100, 1)] {
            let mut e = AudioEncoder::new(rate, channels, 96_000.0).expect("encoder");
            let tone = |i: usize| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            let mut all = Vec::new();
            for k in 0..20 {
                let part: Vec<Frame> = (0..1000).map(|i| [tone(k * 1000 + i); 2]).collect();
                all.extend(e.encode(7, &part).expect("packets"));
            }
            all.extend(e.finish().expect("the end"));
            assert!(all.len() >= 20000 * 50 / rate as usize && all[1].pts == 20_007);
            let mut d = AudioDecoder::new(&track(Codec::Opus)).expect("decoder");
            let got: Vec<Frame> = all.into_iter().flat_map(|p| d.decode(&sample(p)).expect("sound").samples).collect();
            let middle = &got[4800..14_400];
            let loud = (middle.iter().map(|f| f[0] * f[0]).sum::<f32>() / middle.len() as f32).sqrt();
            assert!((loud - 0.3535).abs() < 0.03, "{loud}");
        }
        assert!(AudioEncoder::new(48_000, 3, 1.0).is_err());
        let mut e = AudioEncoder::new(48_000, 2, f64::NAN).expect("encoder");
        assert_eq!(e.encode(0, &[[f32::NAN, f32::INFINITY]; 960]).expect("a packet").len(), 1);
    }
}
