//! Films and sound that scripts take apart by themselves (WebCodecs): each
//! decoder works in a thread of its own.

use super::nodes::{arg_text, text_value};
use super::worker::{buffer, next_id};
use super::{Msg, world};
use crate::media::codec::{AudioDecoder, Picture, Sound, VideoDecoder};
use crate::media::encode::{AudioEncoder, Packet, Planes, VideoEncoder};
use crate::media::hard::{self, Coder, Wish};
use crate::media::sound::Frame;
use crate::media::{Broken, Codec, Colors, Sample, Track, draw};
use crate::paint::Rect;
use bytes::Bytes;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::mpsc::{Receiver, channel};

const NOTHING: Res = Ok(Value::Undefined);
/// Decoders of one page at a time.
const MAX_DECODERS: usize = 32;

pub enum Job {
    /// When it is shown, and its bytes.
    Data(i64, Bytes),
    /// A picture to encode, and whether it has to be a key.
    Picture(i64, Planes, bool),
    Sound(i64, Vec<Frame>),
    /// All before is done.
    Flush(u32),
}

pub enum Done {
    Picture(i64, Picture),
    Sound(i64, Sound),
    /// From an encoder, all that came of one piece.
    Packets(Vec<Packet>),
    /// A piece that had nothing to show.
    Nothing,
    Flushed(u32),
    Broken,
}

/// Samples with marks between their parts, as with a length before each.
pub(crate) fn with_lengths(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + 8);
    let marks: Vec<usize> = (0..b.len().saturating_sub(2)).filter(|i| b[*i..*i + 3] == [0, 0, 1]).collect();
    for (i, at) in marks.iter().enumerate() {
        let end = marks.get(i + 1).copied().unwrap_or(b.len());
        let mut part = &b[at + 3..end];
        // Zeros at the end belong to the next mark.
        while let [rest @ .., 0] = part {
            part = rest;
        }
        out.extend((part.len() as u32).to_be_bytes());
        out.extend(part);
    }
    out
}

fn work(t: &Track, jobs: &Receiver<Job>, tell: &dyn Fn(Done) -> bool) {
    enum Either {
        Pictures(Box<VideoDecoder>),
        Sounds(Box<AudioDecoder>),
    }
    let made = if t.codec.is_video() {
        VideoDecoder::new(t).map(|d| Either::Pictures(Box::new(d)))
    } else {
        AudioDecoder::new(t).map(|d| Either::Sounds(Box::new(d)))
    };
    let Ok(mut decoder) = made else {
        tell(Done::Broken);
        return;
    };
    let is_marked = t.codec == Codec::H264 && t.setup.is_empty();
    while let Ok(job) = jobs.recv() {
        let done = match job {
            Job::Flush(n) => Done::Flushed(n),
            Job::Picture(..) | Job::Sound(..) => Done::Broken,
            Job::Data(pts, data) => {
                let data = if is_marked { with_lengths(&data).into() } else { data };
                let s = Sample { track: t.id, dts: pts, pts, duration: 0, key: false, data, lock: None };
                let result = match &mut decoder {
                    Either::Pictures(d) => d.decode(&s).map(|p| p.map_or(Done::Nothing, |p| Done::Picture(pts, p))),
                    Either::Sounds(d) => d.decode(&s).map(|s| Done::Sound(pts, s)),
                };
                result.unwrap_or(Done::Broken)
            }
        };
        let is_over = matches!(done, Done::Broken);
        if !tell(done) || is_over {
            return;
        }
    }
}

/// The same for encoders.
fn encode(new: Encoder, jobs: &Receiver<Job>, tell: &dyn Fn(Done) -> bool) {
    let mut encoder = new;
    while let Ok(job) = jobs.recv() {
        let made = match (job, &mut encoder) {
            (Job::Picture(pts, p, key), Encoder::Pictures(e)) => e.encode(pts, &p, key),
            (Job::Sound(pts, s), Encoder::Sounds(e)) => e.encode(pts, &s),
            (Job::Picture(pts, p, key), Encoder::Hard(wish, coder)) => {
                if coder.is_none() {
                    *coder = hard::CODERS.get().and_then(|open| open(*wish));
                }
                coder.as_mut().ok_or(Broken).and_then(|c| c.encode(pts, &p, key))
            }
            (Job::Flush(n), e) => {
                let rest = match e {
                    Encoder::Sounds(e) => e.finish(),
                    Encoder::Hard(_, Some(c)) => c.finish(),
                    _ => Ok(Vec::new()),
                };
                let rest = rest.map_or(Done::Broken, Done::Packets);
                if matches!(rest, Done::Broken) || !tell(rest) || !tell(Done::Flushed(n)) {
                    return;
                }
                continue;
            }
            _ => Err(Broken),
        };
        let done = made.map_or(Done::Broken, Done::Packets);
        let is_over = matches!(done, Done::Broken);
        if !tell(done) || is_over {
            return;
        }
    }
}

enum Encoder {
    Pictures(Box<VideoEncoder>),
    Sounds(Box<AudioEncoder>),
    /// That of the graphics card, opened with the first picture.
    Hard(Wish, Option<Box<dyn Coder>>),
}

/// Those that only the graphics card can write.
fn hard_codec(name: &str) -> Option<Codec> {
    match name {
        "avc1" => Some(Codec::H264),
        "av01" => Some(Codec::Av1),
        _ => None,
    }
}

fn can_encode(vm: &mut Vm, c: Call) -> Res {
    let name = arg_text(vm, c, 0)?;
    Ok(Value::Bool(hard_codec(&name).is_some_and(hard::can_encode)))
}

/// `(is it for pictures, bits per second, pictures per second or rate,
/// somebody waits or channels, codec, width, height)`: the number of the encoder and what it adds
/// before the sound, or nothing.
fn open_encoder(vm: &mut Vm, c: Call) -> Res {
    let (bits, rate, more) = (number(vm, c, 1), number(vm, c, 2), number(vm, c, 3));
    let hard = match vm.arg(c, 4) {
        Value::Undefined => None,
        _ => hard_codec(&arg_text(vm, c, 4)?),
    };
    let new = if let Some(codec) = hard {
        let size = (number(vm, c, 5) as u32, number(vm, c, 6) as u32);
        let wish =
            Wish { codec, size, bits: bits.clamp(10_000.0, 1e8) as u32, pictures: rate.clamp(1.0, 240.0) as u32 };
        Ok((Encoder::Hard(wish, None), 0))
    } else if vm.arg(c, 0).truthy() {
        VideoEncoder::new(bits, rate, more != 0.0).map(|e| (Encoder::Pictures(Box::new(e)), 0))
    } else {
        AudioEncoder::new(rate as u32, more as usize, bits)
            .map(|e| (e.delay(), e))
            .map(|(d, e)| (Encoder::Sounds(Box::new(e)), d))
    };
    let Ok((new, delay)) = new else { return NOTHING };
    let w = world(vm);
    if w.codecs.len() >= MAX_DECODERS {
        return NOTHING;
    }
    let (id, inbox, (tx, rx)) = (next_id(), w.inbox.clone(), channel());
    let run = move || encode(new, &rx, &|d| inbox.send(Msg::Decoded(id, Box::new(d))).is_ok());
    if std::thread::Builder::new().name("codec".into()).stack_size(4 << 20).spawn(run).is_err() {
        return NOTHING;
    }
    w.codecs.insert(id, tx);
    Ok(Value::Obj(vm.new_array(vec![Value::Num(id as f64), Value::Num(delay as f64)])))
}

/// `(encoder, time, bytes, width, height, key, whether they are planes)`: a
/// picture, or `(encoder, time, numbers)`: sound with two channels.
fn encoder_data(vm: &mut Vm, c: Call) -> Res {
    let bytes = super::host::bytes_of(vm, &vm.arg(c, 2)).unwrap_or_default();
    let (id, pts) = (number(vm, c, 0), number(vm, c, 1) as i64);
    let (width, height) = (number(vm, c, 3) as usize, number(vm, c, 4) as usize);
    let job = if width == 0 {
        let one = |b: &[u8; 8]| {
            let [l, r] = [[b[0], b[1], b[2], b[3]], [b[4], b[5], b[6], b[7]]];
            [f32::from_le_bytes(l), f32::from_le_bytes(r)]
        };
        Job::Sound(pts, bytes.as_chunks::<8>().0.iter().map(one).collect())
    } else {
        let planes = if vm.arg(c, 6).truthy() {
            Planes { width, height, data: bytes }
        } else {
            Planes::from_rgba(&bytes, width, height).unwrap_or(Planes { width, height, data: Vec::new() })
        };
        Job::Picture(pts, planes, vm.arg(c, 5).truthy())
    };
    give(vm, id, job);
    NOTHING
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

/// `(codec, setup, width or rate, height or channels)`: the number of the
/// decoder, or 0.
fn open(vm: &mut Vm, c: Call) -> Res {
    let codec = match arg_text(vm, c, 0)?.as_str() {
        "avc1" | "avc3" => Codec::H264,
        "vp8" | "vp08" => Codec::Vp8,
        "vp09" => Codec::Vp9,
        "av01" => Codec::Av1,
        "mp4a" => Codec::Aac,
        "opus" => Codec::Opus,
        "mp3" => Codec::Mp3,
        "flac" => Codec::Flac,
        "vorbis" => Codec::Vorbis,
        _ => return Ok(Value::Num(0.0)),
    };
    let setup = super::host::bytes_of(vm, &vm.arg(c, 1)).unwrap_or_default().into();
    let size = (number(vm, c, 2) as u32, number(vm, c, 3) as u32);
    let w = world(vm);
    if w.codecs.len() >= MAX_DECODERS {
        return Ok(Value::Num(0.0));
    }
    let id = next_id();
    let t = Track { id, codec, setup, size, shown: size, colors: Colors::default() };
    let (tx, rx) = channel();
    let inbox = w.inbox.clone();
    let run = move || work(&t, &rx, &|d| inbox.send(Msg::Decoded(id, Box::new(d))).is_ok());
    if std::thread::Builder::new().name("codec".into()).stack_size(4 << 20).spawn(run).is_err() {
        return Ok(Value::Num(0.0));
    }
    w.codecs.insert(id, tx);
    Ok(Value::Num(id as f64))
}

fn give(vm: &mut Vm, id: f64, j: Job) {
    if let Some(d) = world(vm).codecs.get(&(id as u64)) {
        let _ = d.send(j);
    }
}

/// `(decoder, time, bytes)`
fn data(vm: &mut Vm, c: Call) -> Res {
    let bytes = super::host::bytes_of(vm, &vm.arg(c, 2)).unwrap_or_default();
    give(vm, number(vm, c, 0), Job::Data(number(vm, c, 1) as i64, bytes.into()));
    NOTHING
}

/// `(decoder, number)`
fn flush(vm: &mut Vm, c: Call) -> Res {
    give(vm, number(vm, c, 0), Job::Flush(number(vm, c, 1) as u32));
    NOTHING
}

fn close(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0) as u64;
    world(vm).codecs.remove(&id);
    NOTHING
}

/// Rows without anything between them, one plane after the other.
fn tight(p: &Picture) -> Vec<u8> {
    let (cw, ch) = (p.width.div_ceil(1 << p.shared.0), p.height.div_ceil(1 << p.shared.1));
    let mut out = Vec::with_capacity(p.width * p.height + 2 * cw * ch);
    for (i, (w, h)) in [(p.width, p.height), (cw, ch), (cw, ch)].into_iter().enumerate() {
        for y in 0..h {
            let row = p.planes[i].get(y * p.strides[i]..).and_then(|r| r.get(..w));
            match row {
                Some(r) => out.extend_from_slice(r),
                // H.264 leaves out half a colour at an uneven edge.
                None => out.resize(out.len() + w, 128),
            }
        }
    }
    out
}

/// The same with colours for four pixels each, whatever it was before.
pub(super) fn halves(p: &Picture) -> Vec<u8> {
    if p.shared == (1, 1) {
        return tight(p);
    }
    let (cw, ch) = (p.width.div_ceil(2), p.height.div_ceil(2));
    let mut out = tight(p);
    out.truncate(p.width * p.height);
    let (kx, ky) = (1 - p.shared.0.min(1), 1 - p.shared.1.min(1));
    for i in [1, 2] {
        for y in 0..ch {
            for x in 0..cw {
                out.push(p.planes[i].get((y << ky) * p.strides[i] + (x << kx)).copied().unwrap_or(128));
            }
        }
    }
    out
}

/// Something came out of a decoder.
pub fn decoded(vm: &mut Vm, id: u64, d: Done) {
    if !world(vm).codecs.contains_key(&id) {
        return;
    }
    vm.enter(|vm| {
        let num = |v: f64| Value::Num(v);
        let known = |v: Option<u8>| num(v.map_or(2.0, f64::from));
        let mut args = vec![num(id as f64)];
        match d {
            Done::Picture(pts, p) => {
                let bytes = buffer(vm, tight(&p));
                args.extend([text_value("picture"), num(pts as f64), bytes, num(p.width as f64), num(p.height as f64)]);
                args.extend([num(p.shared.0.into()), num(p.shared.1.into())]);
                args.extend([known(p.colors.matrix), known(p.colors.transfer), Value::Bool(p.colors.full)]);
            }
            Done::Sound(pts, s) => {
                let bytes = s.samples.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                args.extend([text_value("sound"), num(pts as f64), buffer(vm, bytes), num(s.rate.into())]);
            }
            Done::Packets(l) => {
                let mut all = Vec::new();
                for p in l {
                    let setup = if p.setup.is_empty() { Value::Undefined } else { buffer(vm, p.setup) };
                    all.extend([num(p.pts as f64), Value::Bool(p.key), buffer(vm, p.data), setup]);
                }
                args.extend([text_value("packets"), Value::Obj(vm.new_array(all))]);
            }
            Done::Nothing => args.push(text_value("nothing")),
            Done::Flushed(n) => args.extend([text_value("flushed"), num(n.into())]),
            Done::Broken => {
                world(vm).codecs.remove(&id);
                args.push(text_value("broken"));
            }
        }
        if let Err(e) = super::hook(vm, "decoded", &args) {
            super::report(vm, e);
        }
    });
}

/// `(planes, width, height, shared, shared, matrix, transfer, full)`: the same
/// as red, green, blue and what covers.
fn colored(vm: &mut Vm, c: Call) -> Res {
    let bytes = super::host::bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    let (w, h) = (number(vm, c, 1) as usize, number(vm, c, 2) as usize);
    let shared = (number(vm, c, 3).min(1.0) as u32, number(vm, c, 4).min(1.0) as u32);
    let (cw, ch) = (w.div_ceil(1 << shared.0), h.div_ceil(1 << shared.1));
    if w == 0 || h == 0 || w.saturating_mul(h) > 1 << 26 || bytes.len() < w * h + 2 * cw * ch {
        return NOTHING;
    }
    let known = |v: f64| (v != 2.0).then_some(v as u8);
    let colors =
        Colors { matrix: known(number(vm, c, 5)), transfer: known(number(vm, c, 6)), full: vm.arg(c, 7).truthy() };
    let (y, rest) = bytes.split_at(w * h);
    let (u, v) = rest.split_at(cw * ch);
    let planes = [y.to_vec(), u.to_vec(), v[..cw * ch].to_vec()];
    let p = Picture { width: w, height: h, planes, strides: [w, cw, cw], shared, colors };
    let mut out = vec![0u32; w * h];
    let all = Rect { x0: 0, y0: 0, x1: w as i32, y1: h as i32 };
    draw::draw(&p, all, all, (&mut out, w), 0xFF00_0000);
    let rgba = out.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
    Ok(buffer(vm, rgba))
}

/// `(file)`: how many frames it has and how often they are shown, or -1 for
/// without an end. Nothing if it cannot be read.
fn picture_about(vm: &mut Vm, c: Call) -> Res {
    let bytes = super::host::bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    if crate::image::ImageData::new(bytes.clone()).is_none() {
        return NOTHING;
    }
    let Some((n, times)) = crate::flipbook::about(&bytes.into()) else { return NOTHING };
    let all = vec![Value::Num(n as f64), Value::Num(times.map_or(-1.0, f64::from))];
    Ok(Value::Obj(vm.new_array(all)))
}

/// `(file, number, callback)`: a frame as bytes in the order of `BGRA`, width,
/// height, when it begins, how long it stays, and whether nothing shines
/// through.
fn picture_frame(vm: &mut Vm, c: Call) -> Res {
    let bytes: Bytes = super::host::bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default().into();
    let (index, f) = (number(vm, c, 1) as usize, vm.arg(c, 2));
    let callback = vm.hold(f);
    world(vm).later(callback, move || {
        let one = || Some((crate::image::ImageData::new(bytes.to_vec())?.straight()?, 0, 0));
        let read = || if crate::flipbook::moves(&bytes) { crate::flipbook::frame(&bytes, index) } else { one() };
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).ok().flatten();
        Box::new(move |vm| {
            let Some((p, time, long)) = got else { return vec![Value::Bool(false)] };
            let (w, h) = p.dimensions();
            let mut data = p.into_raw();
            let is_solid = data.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
            data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
            let data = buffer(vm, data);
            let n = |v: f64| Value::Num(v);
            vec![data, n(w.into()), n(h.into()), n(time as f64), n(long as f64), Value::Bool(is_solid)]
        })
    });
    NOTHING
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("newDecoder", 4, open),
    ("pictureAbout", 1, picture_about),
    ("pictureFrame", 3, picture_frame),
    ("newEncoder", 7, open_encoder),
    ("canEncode", 1, can_encode),
    ("encoderData", 7, encoder_data),
    ("decoderData", 3, data),
    ("decoderFlush", 2, flush),
    ("closeDecoder", 1, close),
    ("colored", 8, colored),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_become_lengths() {
        assert_eq!(with_lengths(&[0, 0, 0, 1, 7, 8, 0, 0, 1, 9]), [0, 0, 0, 2, 7, 8, 0, 0, 0, 1, 9]);
        assert!(with_lengths(&[]).is_empty() && with_lengths(&[1, 2, 3]).is_empty());
        assert_eq!(with_lengths(&[0, 0, 1]), [0, 0, 0, 0]);
    }

    /// Whatever arrives, the thread answers and ends.
    #[test]
    fn nonsense_only_breaks_the_decoder() {
        for codec in [Codec::H264, Codec::Vp9, Codec::Av1, Codec::Aac, Codec::Opus, Codec::Mp3, Codec::Flac] {
            for setup in [vec![], vec![0xFF; 3], vec![1; 40]] {
                let t = Track {
                    id: 1,
                    codec,
                    setup: setup.into(),
                    size: (16, 16),
                    shown: (16, 16),
                    colors: <_>::default(),
                };
                let (tx, rx) = channel();
                for i in 0..4u8 {
                    let _ = tx.send(Job::Data(0, vec![i.wrapping_mul(83); 50].into()));
                }
                let _ = tx.send(Job::Flush(1));
                drop(tx);
                let last = std::cell::Cell::new(false);
                work(&t, &rx, &|d| {
                    last.set(matches!(d, Done::Broken | Done::Flushed(1)));
                    true
                });
                assert!(last.get(), "{codec:?}");
            }
        }
    }
}
