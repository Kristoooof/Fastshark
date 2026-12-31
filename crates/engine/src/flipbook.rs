//! Pictures that move: GIF, WebP and PNG files with several frames. One thread
//! turns the pages of all that somebody looks at. What nobody has painted for a
//! while stands still, and begins again when it is seen.

use crate::image::{Bitmap, ImageData, finished, limited};
use bytes::Bytes;
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::LoopCount;
use image::{AnimationDecoder, Frames, ImageDecoder};
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

/// So long after it was painted last, a picture goes on.
const PATIENCE: Duration = Duration::from_secs(2);
/// The shortest time between two rounds.
const ROUND: Duration = Duration::from_millis(15);

/// How a picture looks in one of the sizes it is shown in.
#[derive(Debug)]
struct Size {
    width: u32,
    height: u32,
    now: Option<Arc<Bitmap>>,
    asked: Instant,
}

#[derive(Debug, Default)]
pub struct Motion(Mutex<(Vec<Size>, bool)>);

impl Motion {
    fn lock(&self) -> MutexGuard<'_, (Vec<Size>, bool)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The current frame in this size, if there is one yet, and whether somebody
    /// has to begin turning the pages.
    pub fn ask(&self, width: u32, height: u32) -> (Option<Arc<Bitmap>>, bool) {
        let mut l = self.lock();
        let asked = Instant::now();
        let now = match l.0.iter_mut().find(|s| (s.width, s.height) == (width, height)) {
            Some(s) => {
                s.asked = asked;
                s.now.clone()
            }
            None => {
                l.0.push(Size { width, height, now: None, asked });
                None
            }
        };
        (now, !std::mem::replace(&mut l.1, true))
    }
}

/// Whether a file has more than one frame, without decoding any.
pub fn moves(b: &[u8]) -> bool {
    if b.starts_with(b"GIF8") {
        return gif_moves(b).unwrap_or(false);
    }
    if b.starts_with(b"RIFF") && b.get(8..16) == Some(b"WEBPVP8X") {
        return b.get(20).is_some_and(|f| f & 2 != 0);
    }
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_moves(b).unwrap_or(false);
    }
    false
}

fn gif_moves(b: &[u8]) -> Option<bool> {
    let table = |flags: u8| if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
    let mut at = 13 + table(*b.get(10)?);
    let mut frames = 0;
    loop {
        match b.get(at)? {
            0x21 => at += 2,
            0x2C => {
                frames += 1;
                if frames > 1 {
                    return Some(true);
                }
                at += 11 + table(*b.get(at + 9)?);
            }
            _ => return Some(false),
        }
        loop {
            let n = usize::from(*b.get(at)?);
            at += n + 1;
            if n == 0 {
                break;
            }
        }
    }
}

fn png_moves(b: &[u8]) -> Option<bool> {
    let mut at = 8;
    loop {
        let n = u32::from_be_bytes(*b.get(at..)?.first_chunk()?) as usize;
        match b.get(at + 4..at + 8)? {
            b"acTL" => return Some(u32::from_be_bytes(*b.get(at + 8..)?.first_chunk()?) > 1),
            b"IDAT" => return Some(false),
            _ => at = at.checked_add(n)?.checked_add(12)?,
        }
    }
}

/// All frames from the first one, and how often they are shown; nothing for
/// without an end.
fn open(b: Bytes) -> Option<(Frames<'static>, Option<u32>)> {
    let times = |l: LoopCount| match l {
        LoopCount::Infinite => None,
        LoopCount::Finite(n) => Some(n.get()),
    };
    let is = |s: &[u8]| b.starts_with(s);
    let (gif, webp) = (is(b"GIF8"), is(b"RIFF"));
    let c = Cursor::new(b);
    Some(if gif {
        let mut d = GifDecoder::new(c).ok()?;
        d.set_limits(limited()).ok()?;
        let n = times(d.loop_count());
        (d.into_frames(), n)
    } else if webp {
        let mut d = WebPDecoder::new(c).ok()?;
        d.set_limits(limited()).ok()?;
        let n = times(d.loop_count());
        (d.into_frames(), n)
    } else {
        let d = PngDecoder::with_limits(c, limited()).ok()?.apng().ok()?;
        let n = times(d.loop_count());
        (d.into_frames(), n)
    })
}

/// How many frames a file has, and how often they are shown; nothing for
/// without an end.
pub fn about(b: &Bytes) -> Option<(usize, Option<u32>)> {
    if !moves(b) {
        return Some((1, Some(1)));
    }
    let read = || open(b.clone()).map(|(frames, times)| (frames.take_while(Result::is_ok).count(), times));
    catch_unwind(AssertUnwindSafe(read)).ok().flatten().filter(|a| a.0 > 0)
}

/// A single frame, when it begins and how long it stays, in microseconds.
pub fn frame(b: &Bytes, index: usize) -> Option<(image::RgbaImage, i64, i64)> {
    let read = || {
        let mut time = 0;
        for (i, f) in open(b.clone())?.0.enumerate() {
            let f = f.ok()?;
            let (n, d) = f.delay().numer_denom_ms();
            let long = i64::from(n) * 1000 / i64::from(d.max(1));
            if i == index {
                return Some((f.into_buffer(), time, long));
            }
            time += long;
        }
        None
    };
    catch_unwind(AssertUnwindSafe(read)).ok().flatten()
}

/// A file that is open at one of its pages.
struct Book {
    image: Weak<ImageData>,
    file: Bytes,
    frames: Frames<'static>,
    left: Option<u32>,
    /// When the next page is due.
    due: Instant,
    /// Whether there was anything since the file was opened.
    any: bool,
    /// The first page comes next.
    is_first: bool,
    /// The pages so far and how long each stays, if they are few and small.
    kept: Vec<(Arc<Bitmap>, Duration)>,
    /// The one that comes next, once all of them are kept.
    at: Option<usize>,
}

/// A drawing that moves, and since when.
struct Play {
    image: Weak<ImageData>,
    drawing: Option<crate::svg::Moving>,
    began: Instant,
    due: Instant,
}

impl Play {
    /// Draws it as it is now. Returns false if it stands still from now on, or
    /// nobody looks at it.
    fn turn(&mut self, now: Instant) -> bool {
        let Some(image) = self.image.upgrade() else { return false };
        let (Some(motion), Some(drawing)) = (&image.motion, &mut self.drawing) else { return false };
        let is_seen = {
            let mut l = motion.lock();
            l.0.retain(|s| now.duration_since(s.asked) < PATIENCE);
            l.1 = !l.0.is_empty();
            l.1
        };
        if !is_seen {
            image.drawing(self.drawing.take());
            return false;
        }
        let sizes: Vec<(u32, u32)> = motion.lock().0.iter().map(|s| (s.width, s.height)).collect();
        let time = now.duration_since(self.began).as_secs_f64();
        let Ok((file, next)) = catch_unwind(AssertUnwindSafe(|| drawing.at(time))) else { return false };
        for (w, h) in &sizes {
            let draw = || crate::image::draw_svg(&file, *w, *h, false, 1.0);
            let Some(b) = catch_unwind(AssertUnwindSafe(draw)).ok().flatten() else { return false };
            if let Some(s) = motion.lock().0.iter_mut().find(|s| (s.width, s.height) == (*w, *h)) {
                s.now = Some(Arc::new(b));
            }
        }
        // Large ones take a while; half as many pictures are enough then.
        let pixels: u64 = sizes.iter().map(|(w, h)| u64::from(*w) * u64::from(*h)).sum();
        let pause = Duration::from_millis(if pixels > 256 * 256 { 33 } else { 16 });
        let wait = next.map(|n| Duration::from_secs_f64((n - time).clamp(0.0, 1e6)));
        // At its end it still has to notice when nobody looks any more.
        self.due = now + wait.map_or(PATIENCE, |w| w.max(pause));
        true
    }
}

/// Pages of a picture up to this size are kept, so that they are decoded once.
const MOST_KEPT: usize = 512 << 10;

impl Book {
    /// Shows the next page. Returns false if there will be no more.
    fn turn(&mut self, now: Instant) -> bool {
        let Some(image) = self.image.upgrade() else { return false };
        let Some(motion) = &image.motion else { return false };
        {
            let mut l = motion.lock();
            l.0.retain(|s| now.duration_since(s.asked) < PATIENCE);
            if l.0.is_empty() {
                l.1 = false;
                return false;
            }
        }
        let sizes: Vec<(u32, u32)> = motion.lock().0.iter().map(|s| (s.width, s.height)).collect();
        // Only as long as it is shown in one size, and that is the same.
        let fits = |b: &Bitmap| sizes.len() == 1 && (b.width, b.height) == sizes[0];
        if self.kept.first().is_some_and(|k| !fits(&k.0)) {
            self.kept.clear();
            if self.at.take().is_some() {
                let Some((frames, _)) = open(self.file.clone()) else { return false };
                self.frames = frames;
            }
        }
        if let Some(at) = &mut self.at {
            let (bitmap, wait) = self.kept[*at].clone();
            *at += 1;
            if *at == self.kept.len() {
                *at = 0;
                self.left = self.left.map(|n| n.saturating_sub(1));
            }
            motion.lock().0.iter_mut().for_each(|s| s.now = Some(bitmap.clone()));
            self.due = (self.due + wait).max(now);
            return self.left != Some(0);
        }
        let frame = match catch_unwind(AssertUnwindSafe(|| self.frames.next())).ok().flatten() {
            Some(Ok(f)) => f,
            _ => {
                self.left = self.left.map(|n| n.saturating_sub(1));
                // The last page stays.
                if !std::mem::take(&mut self.any) || self.left == Some(0) {
                    return false;
                }
                if !self.kept.is_empty() {
                    self.at = Some(0);
                    return true;
                }
                let Some((frames, _)) = open(self.file.clone()) else { return false };
                (self.frames, self.is_first) = (frames, true);
                return true;
            }
        };
        self.any = true;
        let (n, d) = frame.delay().numer_denom_ms();
        let ms = n / d.max(1);
        // Nobody means times that short.
        let wait = Duration::from_millis(if ms <= 10 { 100 } else { ms.into() });
        // Late ones do not run after the time.
        self.due = (self.due + wait).max(now);
        let mut picture = Some(frame.into_buffer());
        for (i, (w, h)) in sizes.iter().enumerate() {
            let own = if i + 1 == sizes.len() { picture.take() } else { picture.clone() };
            let bitmap = own.map(|p| Arc::new(finished(p, *w, *h)));
            // All of them or none.
            if let Some(b) = bitmap.as_ref().filter(|b| fits(b))
                && (self.is_first || !self.kept.is_empty())
                && (self.kept.len() + 1) * b.pixels.len() * 4 <= MOST_KEPT
            {
                self.kept.push((b.clone(), wait));
            } else {
                self.kept.clear();
            }
            self.is_first = false;
            if let Some(s) = motion.lock().0.iter_mut().find(|s| (s.width, s.height) == (*w, *h)) {
                s.now = bitmap.clone();
            }
        }
        true
    }
}

/// Turns the pages until nobody has looked at any for a while. `tell` is called
/// after each round with something new.
pub fn read(new: &Receiver<Arc<ImageData>>, tell: &dyn Fn()) {
    let mut books: Vec<Book> = Vec::new();
    let mut plays: Vec<Play> = Vec::new();
    let mut last = Instant::now();
    loop {
        let now = Instant::now();
        let next = books.iter().map(|b| b.due).chain(plays.iter().map(|p| p.due)).min();
        // With many of them, more are turned at once: each round is painted.
        let round = ROUND * (1 + books.len() as u32 / 20).min(3);
        let wait = next.map_or(Duration::from_secs(5), |d| d.max(last + round).saturating_duration_since(now));
        match new.recv_timeout(wait) {
            Ok(image) if image.is_drawing() => {
                if let Some(mut d) = image.drawing(None) {
                    let now = Instant::now();
                    let began = *d.began.get_or_insert(now);
                    plays.push(Play { image: Arc::downgrade(&image), drawing: Some(d), began, due: now });
                }
            }
            Ok(image) => {
                let file = Bytes::copy_from_slice(image.bytes());
                match catch_unwind(AssertUnwindSafe(|| open(file.clone()))).ok().flatten() {
                    Some((frames, left)) => {
                        let image = Arc::downgrade(&image);
                        books.push(Book {
                            image,
                            file,
                            frames,
                            left,
                            due: Instant::now(),
                            any: false,
                            is_first: true,
                            kept: Vec::new(),
                            at: None,
                        });
                    }
                    None => continue,
                }
            }
            Err(RecvTimeoutError::Timeout) if books.is_empty() && plays.is_empty() => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        if now < last + round {
            continue;
        }
        // Those that are nearly due come along.
        let mut any = false;
        books.retain_mut(|b| {
            if b.due > now + round / 2 {
                return true;
            }
            any = true;
            b.turn(now)
        });
        plays.retain_mut(|p| {
            if p.due > now + round / 2 {
                return true;
            }
            any = true;
            p.turn(now)
        });
        if any {
            last = now;
            tell();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn gif(colors: &[[u8; 3]], repeat: Repeat) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = GifEncoder::new(&mut out);
        e.set_repeat(repeat).expect("repeat");
        for [r, g, b] in colors {
            let p = RgbaImage::from_pixel(8, 6, Rgba([*r, *g, *b, 255]));
            e.encode_frame(Frame::from_parts(p, 0, 0, Delay::from_numer_denom_ms(20, 1))).expect("frame");
        }
        drop(e);
        out
    }

    #[test]
    fn which_files_move() {
        let (one, two) = (gif(&[[255, 0, 0]], Repeat::Infinite), gif(&[[255, 0, 0], [0, 255, 0]], Repeat::Infinite));
        assert!(!moves(&one) && moves(&two));
        for n in 0..two.len() {
            let mut broken = two[..n].to_vec();
            moves(&broken);
            broken.iter_mut().skip(6).step_by(3).for_each(|b| *b ^= 0x5A);
            moves(&broken);
        }
        assert!(!moves(b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffabcd") && !moves(b"RIFF1234WEBPVP8X") && !moves(b""));
    }

    /// Runs until nobody asks any more, and returns the colours that came.
    fn watch(file: Vec<u8>, time: Duration) -> Vec<u32> {
        let image = Arc::new(ImageData::new(file).expect("a picture"));
        let motion = image.motion.as_ref().expect("it moves");
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(motion.ask(4, 3).1);
        tx.send(image.clone()).expect("sent");
        let seen = Mutex::new(Vec::new());
        let all = &seen;
        std::thread::scope(|s| {
            s.spawn(move || {
                read(&rx, &|| {
                    let Some(b) = motion.ask(4, 3).0 else { return };
                    let mut l = all.lock().expect("lock");
                    if l.last() != Some(&b.pixels[0]) {
                        l.push(b.pixels[0]);
                    }
                });
            });
            std::thread::sleep(time);
            drop(tx);
        });
        seen.into_inner().expect("colours")
    }

    #[test]
    fn pages_are_turned() {
        let (r, g, b) = (0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF);
        let file = |repeat| gif(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]], repeat);
        let l = watch(file(Repeat::Infinite), Duration::from_millis(400));
        assert!(l.len() > 5 && l.starts_with(&[r, g, b, r, g]), "{l:x?}");
        // Only so often, and then the last one stays.
        let l = watch(file(Repeat::Finite(1)), Duration::from_millis(400));
        assert!(l == [r, g, b] || l == [r, g, b, r, g, b], "{l:x?}");
    }
}
